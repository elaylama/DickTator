//! WASAPI output sessions. Only the explicitly selected process tree or
//! explicitly selected system endpoint may be activated. Keep a handle to the
//! original process to detect exits and reject reuse of a numeric PID.
use super::{
    audio::{Source, enumerator},
    process::Process,
};
use crate::interface::tr;
use std::{
    collections::BTreeMap,
    mem::ManuallyDrop,
    sync::mpsc::{self, SyncSender},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_OUTOFMEMORY, S_OK},
        Media::Audio::*,
        System::{
            Com::{
                BLOB, CLSCTX_ALL, CoTaskMemAlloc,
                StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                },
            },
            Variant::VT_BLOB,
        },
    },
    core::{Interface, Ref, Result, implement},
};
use windows_sys::Win32::System::SystemInformation::*;

pub fn supported() -> bool {
    // The manifest declares support for Windows 10 and later.
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    unsafe { GetVersionExW(&mut version) != 0 && version.dwBuildNumber >= 20348 }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Application {
    pid: u32,
    created: u64,
    pub name: String,
}

impl Application {
    fn describe(pid: u32) -> Option<Self> {
        let process = Process::open(pid)?;
        Some(Self {
            pid,
            created: process.creation_time()?,
            name: format!(
                "{} · {pid}",
                process.image()?.file_stem()?.to_string_lossy()
            ),
        })
    }

    // Mixer rows use the process ID to distinguish two instances. On
    // the caption panel the permanent track number already does this.
    pub fn caption_name(&self) -> &str {
        self.name
            .rsplit_once(" · ")
            .filter(|(_, id)| id.parse::<u32>() == Ok(self.pid))
            .map_or(&self.name, |(title, _)| title)
    }

    pub fn open(&self, requested: &impl Fn() -> bool) -> Result<(IAudioClient, Process)> {
        let process = Process::open(self.pid).ok_or(E_FAIL)?;
        if process.creation_time() != Some(self.created) || !process.alive() {
            return Err(E_FAIL.into());
        }
        let client = activate(self.pid, requested)?;
        if !process.alive() {
            return Err(E_FAIL.into());
        }
        Ok((client, process))
    }
}

// WASAPI includes the whole process tree. A browser window and its audio
// helper can both appear in the picker, but cannot be independent tracks.
// Take one short-lived snapshot on the capture worker, never on repaint.
type Parents = BTreeMap<u32, u32>;

fn process_parents() -> Option<Parents> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::*,
    };
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut parents = Parents::new();
    if unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } == 0 {
        return None;
    }
    loop {
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            return (unsafe { GetLastError() } == ERROR_NO_MORE_FILES).then_some(parents);
        }
    }
}

fn includes(
    parent: &Application,
    child: &Application,
    parents: &Parents,
    created: &impl Fn(u32) -> Option<u64>,
) -> bool {
    if parent.created > child.created {
        return false;
    }
    // Parent PIDs outlive the original process and may be recycled. Follow
    // only monotonically older links. Privileged intermediates sometimes
    // expose no timestamp, so retain the last known bound in that case.
    let mut latest = child.created;
    let mut pid = child.pid;
    for _ in 0..parents.len() {
        let Some(&next) = parents.get(&pid) else {
            break;
        };
        if next == 0 || next == pid {
            break;
        }
        if next == parent.pid {
            return true;
        }
        if let Some(time) = created(next) {
            if time > latest || time < parent.created {
                return false;
            }
            latest = time;
        }
        pid = next;
    }
    false
}

fn check_trees(
    apps: &[&Application],
    parents: &Parents,
    created: impl Fn(u32) -> Option<u64>,
) -> std::result::Result<(), &'static str> {
    for (i, app) in apps.iter().enumerate() {
        if !parents.contains_key(&app.pid) || created(app.pid) != Some(app.created) {
            return Err(tr(
                "Приложение недоступно. Обнови список.",
                "App unavailable. Refresh the list.",
            ));
        }
        for other in &apps[..i] {
            if app.pid == other.pid
                || includes(app, other, parents, &created)
                || includes(other, app, parents, &created)
            {
                return Err(tr(
                    "Одно приложение уже включает звук другого. Выбери разные источники.",
                    "One app already includes the other’s audio. Choose separate sources.",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn check_sources(sources: &[Source]) -> std::result::Result<(), &'static str> {
    let apps: Vec<_> = sources
        .iter()
        .filter_map(|source| match source {
            Source::Application(app) => Some(app),
            _ => None,
        })
        .collect();
    if apps.len() < 2 {
        return Ok(());
    }
    let parents = process_parents().ok_or_else(|| {
        tr(
            "Не удалось проверить источники. Обнови список или выбери одно приложение.",
            "Could not verify sources. Refresh the list or choose one app.",
        )
    })?;
    check_trees(&apps, &parents, |pid| Process::open(pid)?.creation_time())
}

// Browser audio may belong to a utility process, even though the user
// wants the browser's own process tree. Include visible app roots as explicit
// choices. Do not read window titles, paths beyond the image name or content.
fn visible_apps() -> Vec<u32> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::*,
    };
    unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(window) != 0
                && GetWindow(window, GW_OWNER).is_null()
                && GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0
                && GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION
            {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                if pid != 0 && pid != std::process::id() {
                    (*(data as *mut Vec<u32>)).push(pid);
                }
            }
        }
        1
    }
    let mut result: Vec<u32> = Vec::new();
    unsafe {
        EnumWindows(Some(collect), (&raw mut result) as isize);
    }
    result.sort_unstable();
    result.dedup();
    result
}

pub fn applications() -> Result<Vec<Application>> {
    if !supported() {
        return Ok(vec![]);
    }
    let mut found = BTreeMap::new();
    unsafe {
        let endpoints = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for n in 0..endpoints.GetCount()? {
            let Ok(manager) = endpoints
                .Item(n)
                .and_then(|e| e.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
            else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for i in 0..sessions.GetCount()? {
                let Ok(control) = sessions
                    .GetSession(i)
                    .and_then(|c| c.cast::<IAudioSessionControl2>())
                else {
                    continue;
                };
                if control.IsSystemSoundsSession() == S_OK
                    || control.GetState().ok() == Some(AudioSessionStateExpired)
                {
                    continue;
                }
                if let Ok(pid) = control.GetProcessId()
                    && let Some(app) = Application::describe(pid)
                {
                    found.insert(pid, app);
                }
            }
        }
    }
    let mut open = Vec::new();
    for pid in visible_apps() {
        if !found.contains_key(&pid)
            && let Some(app) = Application::describe(pid)
        {
            open.push(app);
        }
    }
    let mut result: Vec<_> = found.into_values().collect();
    result.sort_by_cached_key(|app| app.name.to_lowercase());
    open.sort_by_cached_key(|app| app.name.to_lowercase());
    result.extend(open);
    Ok(result)
}

// Only signal completion from the system callback. The client and all other
// WASAPI interfaces stay in the MTA of the capture worker.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completion(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

fn parameters(pid: u32) -> AUDIOCLIENT_ACTIVATION_PARAMS {
    AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    }
}

fn activation_blob(pid: u32) -> Result<PROPVARIANT> {
    // windows-rs drops PROPVARIANT via PropVariantClear, which frees a VT_BLOB
    // with the COM task allocator. Give it ownership even on activation errors.
    let size = size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>();
    let request = unsafe { CoTaskMemAlloc(size) }.cast::<AUDIOCLIENT_ACTIVATION_PARAMS>();
    if request.is_null() {
        return Err(E_OUTOFMEMORY.into());
    }
    unsafe { request.write(parameters(pid)) };
    Ok(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size as u32,
                        pBlobData: request.cast(),
                    },
                },
                ..Default::default()
            }),
        },
    })
}

fn activate(pid: u32, requested: &impl Fn() -> bool) -> Result<IAudioClient> {
    if pid == 0 || !supported() || !requested() {
        return Err(E_FAIL.into());
    }
    let variant = activation_blob(pid)?;
    let (notify, pending) = mpsc::sync_channel(1);
    let done: IActivateAudioInterfaceCompletionHandler = Completion(notify).into();
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&variant),
            &done,
        )?;
        pending
            .recv_timeout(Duration::from_secs(8))
            .map_err(|_| E_FAIL)?;
        if !requested() {
            return Err(E_FAIL.into());
        }
        let mut status = E_FAIL;
        let mut object = None;
        operation.GetActivateResult(&mut status, &mut object)?;
        status.ok()?;
        object.ok_or(E_FAIL)?.cast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(pid: u32, created: u64) -> Application {
        Application {
            pid,
            created,
            name: format!("Player · {pid}"),
        }
    }

    #[test]
    fn floating_titles_hide_only_the_pickers_process_id() {
        let mut app = fixture(4321, 10);
        app.name = "Player · 2 · 4321".into();
        assert_eq!(app.caption_name(), "Player · 2");
        assert_eq!(app.name, "Player · 2 · 4321");
        app.name = "Meeting · 2".into();
        assert_eq!(app.caption_name(), "Meeting · 2");
    }

    #[test]
    fn nested_apps_conflict_in_either_order_but_siblings_can_mix() {
        let root = fixture(10, 100);
        let helper = fixture(20, 200);
        let audio = fixture(30, 300);
        let sibling = fixture(40, 300);
        let parents = Parents::from([(10, 0), (20, 10), (30, 20), (40, 10)]);
        let times = |pid| match pid {
            10 => Some(100),
            20 => Some(200),
            30 | 40 => Some(300),
            _ => None,
        };
        for pair in [
            [&root, &helper],
            [&helper, &root],
            [&root, &audio],
            [&audio, &root],
        ] {
            assert!(check_trees(&pair, &parents, times).is_err());
        }
        assert!(check_trees(&[&sibling, &audio], &parents, times).is_ok());
        let mut renamed = audio.clone();
        renamed.name = "Renamed".into();
        assert!(check_trees(&[&audio, &renamed], &parents, times).is_err());
        // Access denied on the helper must not hide a real ancestor.
        let restricted = |pid| if pid == 20 { None } else { times(pid) };
        assert!(check_trees(&[&root, &audio], &parents, restricted).is_err());
        assert!(check_trees(&[&sibling, &audio], &parents, restricted).is_ok());
    }

    #[test]
    fn reused_pids_do_not_connect_unrelated_process_trees() {
        let root = fixture(10, 100);
        let audio = fixture(30, 300);
        let parents = Parents::from([(10, 0), (20, 10), (30, 20)]);
        // A new process now occupies the PID of the dead helper.
        let times = |pid| match pid {
            10 => Some(100),
            20 => Some(400),
            30 => Some(300),
            _ => None,
        };
        assert!(check_trees(&[&root, &audio], &parents, times).is_ok());
        // A changed selected PID is a different situation: require refresh.
        assert!(check_trees(&[&root, &fixture(30, 1)], &parents, times).is_err());
        assert!(check_trees(&[&root, &fixture(99, 1)], &parents, times).is_err());
        assert!(check_sources(&[Source::Application(fixture(0, 1))]).is_ok());
    }

    #[test]
    fn activation_parameters_survive_repeated_variant_cleanup() {
        let _com = super::super::Com::worker().unwrap();
        for pid in 1..=128 {
            let value = activation_blob(pid).unwrap();
            let variant = unsafe { &*value.Anonymous.Anonymous };
            assert_eq!(variant.vt, VT_BLOB);
            let blob = unsafe { variant.Anonymous.blob };
            assert_eq!(
                blob.cbSize as usize,
                size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>()
            );
            assert!(!blob.pBlobData.is_null());
            let request = unsafe { &*blob.pBlobData.cast::<AUDIOCLIENT_ACTIVATION_PARAMS>() };
            let options = unsafe { request.Anonymous.ProcessLoopbackParams };
            assert_eq!(options.TargetProcessId, pid);
            drop(value);
        }
    }

    #[test]
    fn loopback_only_includes_the_requested_process() {
        let request = parameters(712);
        assert_eq!(
            request.ActivationType,
            AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK
        );
        let options = unsafe { request.Anonymous.ProcessLoopbackParams };
        assert_eq!(options.TargetProcessId, 712);
        assert_eq!(
            options.ProcessLoopbackMode,
            PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
        );
        assert!(activate(0, &|| true).is_err());
        assert!(Process::open(0).is_none());
        assert!(Process::open(std::process::id()).is_none());
    }

    #[test]
    fn missing_source_never_degrades_to_whole_device() {
        let app = Application {
            pid: 0,
            created: 0,
            name: "No longer running".into(),
        };
        assert!(app.open(&|| true).is_err());
    }

    #[test]
    fn application_lanes_stay_distinct_and_swap_with_their_settings() {
        use crate::desktop::project::Project;
        use dicktator_core::studio::Mode;

        // Synthetic identities only. No process lookup or audio client.
        let app = |pid| fixture(pid, 1);
        let source = |pid| Some(Source::Application(app(pid)));
        let mut job = Project::new(Mode::Live);
        job.choose_source(1, source(1));
        job.languages[2] = 1;
        job.add_application();
        assert!(job.three);
        assert_eq!(job.languages[2], crate::recognition::AUTO_INDEX);
        assert!(!job.allows_app(2, &app(1)));
        job.choose_source(2, source(1));
        assert_eq!(job.source[2], None);
        assert!(job.allows_app(2, &app(2)));
        job.choose_source(2, source(2));
        assert!(!job.allows_app(1, &app(2)));
        job.languages[1..].copy_from_slice(&[0, 1]);
        job.mix(1, 75, true);
        job.mix(2, 125, false);
        job.swap_apps();
        assert_eq!(job.source[1..], [source(2), source(1)]);
        assert_eq!(job.languages[1..], [1, 0]);
        assert_eq!(job.gain[1..], [125, 75]);
        assert_eq!(job.muted[1..], [false, true]);

        job.choose_source(1, Some(Source::Speakers));
        assert!(!job.three);
        job.choose_source(2, source(2)); // stale picker event
        assert_eq!(job.source[1..], [Some(Source::Speakers), None]);
    }
}

#[cfg(test)]
mod check;
