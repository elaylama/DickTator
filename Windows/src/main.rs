#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[macro_use]
mod interface;
#[cfg(windows)]
mod desktop;
mod recognition;

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some("--self-test".as_ref()) {
        let check = recognition::self_test().and_then(|()| {
            dicktator_core::translation::verify(&recognition::assets()?.translations)
                .map_err(String::from)
        });
        return match check {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    {
        desktop::run()
    }
    #[cfg(not(windows))]
    {
        eprintln!("Use Windows for dictation, or pass --self-test to check the embedded models.");
        ExitCode::FAILURE
    }
}
