use crate::config;
use crate::engine::Engine;
use crate::win::{self, HotkeyEvent};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;

pub fn run_daemon(preview_on_start: bool, console_on_start: bool) -> anyhow::Result<()> {
    crate::win_singleton::acquire_or_exit();

    let cfg = config::load();
    if let Ok(exe) = std::env::current_exe() {
        if cfg.auto_start != win::get_auto_start() {
            let _ = win::set_auto_start(cfg.auto_start, &exe);
        }
    }

    let engine = Arc::new(Engine::new(cfg));
    let (net_tx, net_rx) = channel::<String>();

    // Background worker for network (daily update, random_next, pool refill)
    {
        let eng = engine.clone();
        thread::spawn(move || {
            let mut last_refill = std::time::Instant::now() - std::time::Duration::from_secs(3600);
            loop {
                match net_rx.recv_timeout(std::time::Duration::from_secs(20)) {
                    Ok(cmd) => match cmd.as_str() {
                        "update_now" => {
                            if let Err(e) = eng.daily_update(true, None) {
                                win::log_line(&format!("manual daily update failed: {e:#}"));
                            }
                        }
                        "random_next" => {
                            if let Err(e) = eng.random_next(None) {
                                win::log_line(&format!("random_next failed: {e:#}"));
                            }
                        }
                        "refill_pool" => { let _ = eng.refill_pool(16); }
                        "refill_idle" => {
                            if last_refill.elapsed() >= std::time::Duration::from_secs(600) {
                                let _ = eng.refill_pool(4);
                                last_refill = std::time::Instant::now();
                            }
                        }
                        _ => {}
                    },
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if eng.should_run_daily_now() {
                            if let Err(e) = eng.daily_update(false, None) {
                                win::log_line(&format!("scheduled daily update failed: {e:#}"));
                            }
                        }
                        if last_refill.elapsed() >= std::time::Duration::from_secs(1800) {
                            let _ = eng.refill_pool(3);
                            last_refill = std::time::Instant::now();
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    let (ev_tx, ev_rx) = channel::<HotkeyEvent>();
    thread::spawn(move || {
        crate::win::run_message_loop(ev_tx, Box::new(|| {}), true);
    });

    // Simple pure-Rust loop in daemon thread (NO GPUI runtime loaded in daemon!)
    loop {
        match ev_rx.recv_timeout(std::time::Duration::from_secs(20)) {
            Ok(ev) => {
                match ev {
                    HotkeyEvent::Hotkey(_) | HotkeyEvent::TrayLeftClick => {
                        // Toggle preview window if open (single instance of preview)
                        if !spawn_preview_child("preview-window", false) {
                            // preview already running -> close it via IPC
                            crate::win::close_open_window_of("wallhaven-daily", 1);
                        }
                    }
                    HotkeyEvent::TrayMenu(id) => match id {
                        1001 => { let _ = spawn_preview_child("preview-window", false); }
                        1002 => { let _ = spawn_preview_child("console-window", false); }
                        1003 => { let _ = net_tx.send("update_now".to_string()); }
                        1004 => { let _ = net_tx.send("random_next".to_string()); }
                        1005 => { let _ = net_tx.send("refill_pool".to_string()); }
                        1006 => {
                            let mut c = config::load();
                            c.auto_start = !c.auto_start;
                            let _ = config::save(&c);
                            if let Ok(exe) = std::env::current_exe() {
                                let _ = win::set_auto_start(c.auto_start, &exe);
                            }
                        }
                        1007 => {
                            let _ = Command::new("explorer.exe").arg(&engine.cfg.data_dir).spawn();
                        }
                        1099 => {
                            // Quit daemon: stop message loop by posting WM_QUIT to its thread? Simplest: exit process
                            win::log_line("daemon exiting via tray Quit");
                            std::process::exit(0);
                        }
                        _ => {}
                    },
                    HotkeyEvent::TimerTick => {}
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// Spawn a short-lived preview/console child process (runs GPUI, exits on close).
/// Returns false if that child kind is already running and toggle means close.
fn spawn_preview_child(mode: &str, allow_relaunch: bool) -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    // Use a named mutex per child mode to avoid duplicate preview windows
    let mutex_name = if mode == "preview-window" { r"Local\WallhavenDaily.PreviewChild.v1" } else { r"Local\WallhavenDaily.ConsoleChild.v1" };
    let already = crate::win_singleton::mutex_exists(mutex_name);
    if already {
        if mode == "preview-window" {
            // Toggle: close existing preview
            crate::win::close_open_window_of("wallhaven-daily", 0);
        }
        return false;
    }
    let _ = allow_relaunch;
    let _ = Command::new(exe).arg(mode).spawn();
    true
}
