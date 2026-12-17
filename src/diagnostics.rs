use crate::{process::Session, profiles, wide};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::*;

const CHECKS: &[(&str, &str)] = &[
    ("www.youtube.com", "/"),
    ("discord.com", "/api/v10/gateway"),
    ("discordapp.com", "/api/v9/gateway"),
    ("soundcloud.com", "/"),
    (
        "a-v2.sndcdn.com",
        "/assets/images/sc-icons/favicon-48x48-8466dd3758.png",
    ),
    ("open.spotify.com", "/"),
];

pub const TOTAL_CHECKS: usize = CHECKS.len();

pub struct ResultRow {
    pub filename: String,
    pub label: String,
    pub passed: usize,
    pub milliseconds: u128,
}

pub enum Event {
    Progress(String),
    Finished(Vec<ResultRow>),
    Failed(String),
}

pub fn run(folder: PathBuf, cancel: Arc<AtomicBool>, sender: Sender<Event>) {
    let result = (|| -> Result<Vec<ResultRow>, String> {
        if crate::process::winws_running().map_err(|error| error.to_string())? {
            return Err("Уже работает внешний winws. Останови его перед подбором.".into());
        }
        let mut rows = Vec::new();
        for profile in profiles::scan(&folder)? {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let _ = sender.send(Event::Progress(format!(
                "Проверка {}...\nYouTube / Discord / Gravecord / SoundCloud / Spotify",
                profile.label
            )));
            let args = profiles::launch_args(&folder, &profile.filename)?;
            if profiles::needs_tcp_timestamps(&args) {
                let _ = crate::process::enable_tcp_timestamps();
            }
            let worker = Session::start(
                &profiles::executable(&folder),
                &folder.join("bin"),
                args.as_ref(),
            )
            .map_err(|error| error.to_string())?;
            thread::sleep(Duration::from_millis(600));
            let started = Instant::now();
            let mut passed = 0;
            if worker
                .exit_code()
                .map_err(|error| error.to_string())?
                .is_none()
            {
                let checks: Vec<_> = CHECKS
                    .iter()
                    .copied()
                    .map(|(host, path)| thread::spawn(move || probe(host, path)))
                    .collect();
                for check in checks {
                    passed += usize::from(check.join().unwrap_or(false));
                }
            }
            worker.stop().map_err(|error| error.to_string())?;
            for _ in 0..50 {
                if worker
                    .exit_code()
                    .map_err(|error| error.to_string())?
                    .is_some()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            if worker
                .exit_code()
                .map_err(|error| error.to_string())?
                .is_none()
            {
                return Err("Предыдущая стратегия ещё завершает работу.".into());
            }
            rows.push(ResultRow {
                filename: profile.filename,
                label: profile.label,
                passed,
                milliseconds: started.elapsed().as_millis(),
            });
        }
        rows.sort_by_key(|row| (std::cmp::Reverse(row.passed), row.milliseconds));
        Ok(rows)
    })();
    match result {
        Ok(rows) => {
            let _ = sender.send(Event::Finished(rows));
        }
        Err(error) => {
            let _ = sender.send(Event::Failed(error));
        }
    }
}

struct Handle(*mut std::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}
fn handle(raw: *mut std::ffi::c_void) -> Option<Handle> {
    (!raw.is_null()).then_some(Handle(raw))
}

fn probe(host: &str, path: &str) -> bool {
    unsafe {
        // Fresh direct connections exercise the active local DPI strategy.
        let Some(session) = handle(WinHttpOpen(
            wide("ZapretUI diagnostics").as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )) else {
            return false;
        };
        WinHttpSetTimeouts(session.0, 2500, 2500, 3000, 3000);
        let Some(connection) = handle(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0))
        else {
            return false;
        };
        let Some(request) = handle(WinHttpOpenRequest(
            connection.0,
            std::ptr::null(),
            wide(path).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        )) else {
            return false;
        };
        if WinHttpSendRequest(request.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0
        {
            return false;
        }
        let mut code = 0u32;
        let mut size = 4;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut code as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
        ) == 0
        {
            return false;
        }
        if !(200..400).contains(&code) {
            return false;
        }
        let mut buffer = [0u8; 1024];
        let mut received = 0;
        WinHttpReadData(
            request.0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut received,
        ) != 0
            && received > 0
    }
}
