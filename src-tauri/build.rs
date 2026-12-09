/// Every app command. Declaring them in the app manifest makes Tauri generate
/// an `allow-<command>` permission for each, and denies any command that the
/// capability file does not list.
const COMMANDS: &[&str] = &[
    "app_status",
    "user_activity",
    "initialize",
    "unlock",
    "unlock_with_pin",
    "set_pin",
    "remove_pin",
    "lock",
    "begin_new_wallet",
    "confirm_new_wallet",
    "import_wallet",
    "import_private_key",
    "rescan_wallet",
    "list_wallets",
    "list_accounts",
    "new_account",
    "rename_account",
    "rename_wallet",
    "set_account_hidden",
    "remove_wallet",
    "reveal_phrase",
    "reveal_private_key",
    "change_password",
    "get_portfolio",
    "sync_history",
    "query_ledger",
    "set_note",
    "add_label",
    "remove_label",
    "list_labels",
    "export_csv",
    "prepare_send",
    "confirm_send",
    "send_status",
    "prepare_swap",
    "confirm_swap",
    "list_contacts",
    "save_contact",
    "remove_contact",
    "recent_recipients",
    "get_price_chart",
    "get_settings",
    "update_settings",
    "test_rpc",
    "set_coingecko_key",
    "import_price_file",
    "set_network",
    "request_airdrop",
    "open_explorer",
    "open_credit_link",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
