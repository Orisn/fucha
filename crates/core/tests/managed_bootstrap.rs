//! Separate process: never select a managed profile in tests of legacy MDM.
use mdm_core::{secrets, store::Loaded};

#[test]
fn managed_bootstrap_starts_fresh_and_disables_all_credential_paths() {
    secrets::install_disabled().unwrap();
    assert_eq!(
        secrets::install_disabled(),
        Err(secrets::CredentialModeAlreadySelected)
    );
    let loaded = Loaded::fresh();
    assert!(loaded.items.is_empty());
    assert!(loaded.queues.is_empty());
    assert!(loaded.columns.is_none());
    assert_eq!(loaded.next_id, 1);
    assert!(serde_json::to_value(loaded.settings.for_disk()).is_ok());

    let mut settings = loaded.settings;
    settings.proxy_pass = "inert-test-value".into();
    assert!(serde_json::to_value(settings.for_disk()).is_err());
    assert!(secrets::prepared(|| serde_json::to_value(settings)).is_err());
    for value in [
        "plain:fixture",
        "keychain:fixture/empty/test",
        "dpapi:Zml4dHVyZQ==",
    ] {
        assert!(
            serde_json::from_value::<mdm_core::settings::Settings>(
                serde_json::json!({ "proxy_pass": value })
            )
            .is_err()
        );
    }
    assert!(
        serde_json::from_value::<mdm_core::settings::Settings>(
            serde_json::json!({ "site_logins": [["fixture.invalid", "user", "inert"]] })
        )
        .is_err()
    );

    std::thread::spawn(|| {
        assert!(secrets::open("keychain:fixture/empty/test").is_none());
        assert!(secrets::pass().is_none());
        let v = secrets::vault();
        assert!(!v.pending());
        assert_eq!(v.forget_all(), Ok(0));
    })
    .join()
    .unwrap();
}
