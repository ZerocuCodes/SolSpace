mod commands;
mod deposits;
mod state;
mod synclog;

use std::time::Duration;

use tauri::{Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use wallet_core::WalletError;

use crate::state::AppState;

/// How often the auto-lock timer is checked.
const AUTO_LOCK_CHECK: Duration = Duration::from_secs(15);

/// How often balances are checked for deposits in the background (the
/// Dashboard's own refreshes are checked too). One batched RPC request.
const DEPOSIT_CHECK: Duration = Duration::from_secs(60);

/// Constant text for a startup failure: never paths, URLs or secrets.
fn startup_error_message(e: &WalletError) -> String {
    if *e == WalletError::Io(state::DATA_DIR_IN_USE.to_string()) {
        return "SOL Wallet is already running, or another program is using its data \
                folder. Close it and start SOL Wallet again."
            .to_string();
    }
    format!(
        "SOL Wallet could not open its data folder and will close. Error type: {}.",
        e.kind()
    )
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Must be the first plugin: a second launch exits at once and
        // focuses this window instead (two processes would each overwrite
        // the vault; `AppState::open` also locks the data folder).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        // Dialog: the webview may only use save/open (see capabilities).
        .plugin(tauri_plugin_dialog::init())
        // Opener: used from Rust by `open_explorer` and `open_credit_link` only; the webview has
        // no opener permission.
        .plugin(tauri_plugin_opener::init())
        // Notification: used from Rust only (deposits); the webview has no
        // notification permission.
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let state = match AppState::open(&dir) {
                Ok(state) => state,
                Err(e) => {
                    // Say why and exit, instead of a panic without a window.
                    // (A blocking dialog would deadlock here: setup runs on
                    // the main thread.)
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.hide();
                    }
                    let handle = app.handle().clone();
                    app.dialog()
                        .message(startup_error_message(&e))
                        .title("SOL Wallet")
                        .kind(MessageDialogKind::Error)
                        .show(move |_| handle.exit(1));
                    return Ok(());
                }
            };
            let emitter = app.handle().clone();
            state.set_locked_hook(Box::new(move || {
                let _ = emitter.emit(commands::EVENT_LOCKED, ());
            }));
            let notifier = app.handle().clone();
            state.set_deposit_hook(Box::new(move |found| {
                for d in found {
                    let (title, body) = deposits::message(d);
                    let _ = notifier
                        .notification()
                        .builder()
                        .title(title)
                        .body(body)
                        .show();
                }
                let _ = notifier.emit(commands::EVENT_DEPOSIT, ());
            }));
            app.manage(state);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(AUTO_LOCK_CHECK);
                loop {
                    tick.tick().await;
                    // Emits `locked` (via the hook) when it fires.
                    handle.state::<AppState>().check_auto_lock();
                }
            });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(DEPOSIT_CHECK);
                loop {
                    tick.tick().await;
                    // Errors (offline, rate limits) just wait for the next tick.
                    let _ = commands::inner::check_deposits(&handle.state::<AppState>()).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_status,
            commands::user_activity,
            commands::initialize,
            commands::unlock,
            commands::unlock_with_pin,
            commands::set_pin,
            commands::remove_pin,
            commands::lock,
            commands::begin_new_wallet,
            commands::confirm_new_wallet,
            commands::import_wallet,
            commands::import_private_key,
            commands::rescan_wallet,
            commands::list_wallets,
            commands::list_accounts,
            commands::new_account,
            commands::rename_account,
            commands::rename_wallet,
            commands::set_account_hidden,
            commands::remove_wallet,
            commands::reveal_phrase,
            commands::reveal_private_key,
            commands::change_password,
            commands::get_portfolio,
            commands::sync_history,
            commands::query_ledger,
            commands::set_note,
            commands::add_label,
            commands::remove_label,
            commands::list_labels,
            commands::export_csv,
            commands::prepare_send,
            commands::confirm_send,
            commands::send_status,
            commands::prepare_swap,
            commands::confirm_swap,
            commands::list_contacts,
            commands::save_contact,
            commands::remove_contact,
            commands::recent_recipients,
            commands::get_price_chart,
            commands::get_settings,
            commands::update_settings,
            commands::test_rpc,
            commands::set_coingecko_key,
            commands::import_price_file,
            commands::set_network,
            commands::request_airdrop,
            commands::open_explorer,
            commands::open_credit_link,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn startup_error_messages_are_constant() {
        let in_use = startup_error_message(&WalletError::Io(state::DATA_DIR_IN_USE.into()));
        assert!(in_use.contains("already running"), "{in_use}");
        let db = startup_error_message(&WalletError::Db(r"C:\Users\x\app.sqlite: locked".into()));
        assert_eq!(
            db,
            "SOL Wallet could not open its data folder and will close. Error type: Db."
        );
    }

    // A command missing from build.rs or the capability is denied at runtime
    // ("Command X not allowed by ACL"), which no other test sees.
    #[test]
    fn every_command_is_allowed() {
        let lib = include_str!("lib.rs");
        let build = include_str!("../build.rs");
        let caps = include_str!("../capabilities/default.json");
        let handler = lib
            .split("generate_handler![")
            .nth(1)
            .and_then(|s| s.split("])").next())
            .expect("handler list");
        let mut count = 0;
        for line in handler.lines() {
            let Some(name) = line.trim().strip_prefix("commands::") else {
                continue;
            };
            let name = name.trim_end_matches(',');
            count += 1;
            assert!(
                build.contains(&format!("\"{name}\"")),
                "{name} missing from build.rs COMMANDS"
            );
            let perm = format!("\"allow-{}\"", name.replace('_', "-"));
            assert!(
                caps.contains(&perm),
                "{perm} missing from capabilities/default.json"
            );
        }
        assert!(count > 40, "parsed only {count} commands");
    }
}
