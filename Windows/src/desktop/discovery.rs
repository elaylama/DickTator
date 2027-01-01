//! WASAPI device and session enumeration can wait on drivers. Deliver a plain
//! data snapshot to the owning STA. Never move COM objects across apartments.
use super::{Com, audio, driver::Access, loopback};
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

pub const READY: u32 = WM_APP + 8;
pub const REQUEST: u32 = WM_APP + 9;

#[derive(Default)]
pub struct Devices {
    pub mics: Option<Vec<audio::Device>>,
    pub apps: Option<Vec<loopback::Application>>,
}

#[derive(Default)]
pub struct Discovery {
    pending: Option<Receiver<Devices>>,
    requested_apps: bool,
    studio_next: bool,
    mics_at: Option<Instant>,
    apps_at: Option<Instant>,
}

impl Discovery {
    // Coalesce fast navigation. An explicit Refresh can always bypass the
    // short cache. A compact request never scans audio sessions or processes.
    pub fn start(&mut self, window: HWND, apps: bool, refresh: bool) {
        if self.pending.is_some() {
            self.studio_next |= apps && !self.requested_apps;
            return;
        }
        let time = if apps { self.apps_at } else { self.mics_at };
        if !refresh && time.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        // A lock/suspend discards the receiver, not a blocked driver call.
        let Ok(lease) = Access::Discovery.reserve() else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let destination = window as usize;
        let task = thread::Builder::new()
            .name("Audio devices".into())
            .spawn(move || {
                let snapshot = if let Ok(_com) = Com::worker() {
                    Devices {
                        mics: audio::devices().ok(),
                        apps: if apps {
                            loopback::applications().ok()
                        } else {
                            None
                        },
                    }
                } else {
                    Devices::default()
                };
                drop(lease);
                if tx.send(snapshot).is_ok() {
                    // Wakeup only. No pointer, device name or process data in the message.
                    unsafe {
                        PostMessageW(destination as HWND, READY, 0, 0);
                    }
                }
            });
        if task.is_ok() {
            self.pending = Some(rx);
            self.requested_apps = apps;
        }
    }

    pub fn take(&mut self, window: HWND) -> Option<Devices> {
        let received = match self.pending.as_ref()?.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Devices::default(),
        };
        self.pending = None;
        if received.mics.is_some() {
            self.mics_at = Some(Instant::now());
        }
        if received.apps.is_some() {
            self.apps_at = Some(Instant::now());
        }
        if std::mem::take(&mut self.studio_next) {
            self.start(window, true, true);
        }
        Some(received)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_completed_requests_may_refresh_the_device_cache() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut scan = Discovery {
            pending: Some(rx),
            ..Default::default()
        };
        let window = std::ptr::null_mut();
        assert!(scan.take(window).is_none());
        assert!(scan.pending.is_some());
        tx.send(Devices {
            mics: Some(Vec::new()),
            apps: None,
        })
        .unwrap();
        assert!(scan.take(window).unwrap().mics.is_some());
        assert!(scan.mics_at.is_some() && scan.apps_at.is_none());
        scan.start(window, false, false);
        assert!(scan.pending.is_none());
        assert!(scan.take(window).is_none());
    }
}
