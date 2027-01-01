use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{Common::COMDLG_FILTERSPEC, *},
    },
    core::{PWSTR, Result, w},
};
use windows_sys::Win32::{
    Foundation::HWND as RawWindow,
    UI::{Shell as shell, WindowsAndMessaging::SW_SHOWNORMAL},
};

unsafe fn take_path(value: PWSTR) -> PathBuf {
    unsafe {
        let path = OsString::from_wide(value.as_wide());
        CoTaskMemFree(Some(value.0.cast()));
        path.into()
    }
}

pub fn music() -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Music, KF_FLAG_DEFAULT, None).ok()?;
        Some(take_path(path).join("DickTator"))
    }
}

pub fn choose(owner: RawWindow, folder: bool) -> Result<PathBuf> {
    unsafe {
        let picker: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options = picker.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT;
        if folder {
            options |= FOS_PICKFOLDERS;
            picker.SetTitle(ui_wide!("Папка для сохранения", "Destination folder"))?;
        } else {
            options |= FOS_FILEMUSTEXIST;
            picker.SetTitle(ui_wide!(
                "Выбери медиа, субтитры или проект DickTator",
                "Choose media, subtitles or a DickTator project"
            ))?;
            picker.SetFileTypes(&[
                COMDLG_FILTERSPEC {
                    pszName: ui_wide!("Медиа, субтитры и проекты DickTator", "Media, subtitles and DickTator projects"),
                    pszSpec: w!("*.wav;*.wave;*.mp3;*.m4a;*.mp4;*.aac;*.flac;*.ogg;*.oga;*.opus;*.webm;*.aif;*.aiff;*.caf;*.mka;*.mkv;*.srt;*.vtt;*.dicktator"),
                },
                COMDLG_FILTERSPEC {
                    pszName: ui_wide!("Субтитры SRT и WebVTT", "SRT and WebVTT subtitles"),
                    pszSpec: w!("*.srt;*.vtt"),
                },
                COMDLG_FILTERSPEC {
                    pszName: ui_wide!("Проекты DickTator", "DickTator projects"),
                    pszSpec: w!("*.dicktator"),
                },
            ])?;
        }
        picker.SetOptions(options)?;
        picker.Show(Some(HWND(owner)))?;
        let item = picker.GetResult()?;
        Ok(take_path(item.GetDisplayName(SIGDN_FILESYSPATH)?))
    }
}

pub fn open_folder(owner: RawWindow, path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    if !path.is_dir() {
        return false;
    }
    let value = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        shell::ShellExecuteW(
            owner,
            windows_sys::core::w!("open"),
            value.as_ptr(),
            null_mut(),
            null_mut(),
            SW_SHOWNORMAL,
        ) as isize
            > 32
    }
}

pub fn dropped(handle: shell::HDROP) -> Option<PathBuf> {
    unsafe {
        let count = shell::DragQueryFileW(handle, u32::MAX, null_mut(), 0);
        let len = shell::DragQueryFileW(handle, 0, null_mut(), 0);
        let mut buffer = vec![0; len as usize + 1];
        let end = shell::DragQueryFileW(handle, 0, buffer.as_mut_ptr(), len + 1);
        shell::DragFinish(handle);
        if count != 1 || end == 0 || end != len {
            return None;
        }
        Some(OsString::from_wide(&buffer[..len as usize]).into())
    }
}
