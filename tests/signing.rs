use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use app::services::signing::{SigningKey, check_agent_config, has_valid_signature, keygrip_for};
use laravel::testing::prelude::*;

const PASSPHRASE: &str = "senha-de-teste-123";

#[laravel::test]
fn the_agent_config_must_allow_presets_with_a_long_max_ttl() {
    assert!(check_agent_config("allow-preset-passphrase\nmax-cache-ttl 31536000\n").is_ok());
    assert!(check_agent_config("allow-preset-passphrase\nmax-cache-ttl 21600\n").is_err());
    assert!(check_agent_config("max-cache-ttl 31536000\n").is_err());
    assert!(check_agent_config("allow-preset-passphrase\n# max-cache-ttl 31536000\n").is_err());
}

#[laravel::test]
fn the_keygrip_belongs_to_the_requested_fingerprint() {
    let listing = "sec:u:255:22:AAAA:::::::scSC:\nfpr:::::::::1111111111111111111111111111111111111111:\ngrp:::::::::AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:\nssb:u:255:18:BBBB:::::::s:\nfpr:::::::::2222222222222222222222222222222222222222:\ngrp:::::::::BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB:\n";

    assert_eq!(
        keygrip_for(listing, "2222222222222222222222222222222222222222").as_deref(),
        Some("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB")
    );
    assert_eq!(keygrip_for(listing, "3333333333333333333333333333333333333333"), None);
}

#[laravel::test]
fn only_a_validsig_from_the_expected_key_counts() {
    let status = "[GNUPG:] GOODSIG X\n[GNUPG:] VALIDSIG 1111111111111111111111111111111111111111 2026-12-09 1 0 4 0 22 10 01 1111111111111111111111111111111111111111\n";

    assert!(has_valid_signature(status, "1111111111111111111111111111111111111111"));
    assert!(!has_valid_signature(status, "2222222222222222222222222222222222222222"));
}

#[laravel::test]
async fn unlocking_enables_unattended_signing_and_rejects_a_wrong_passphrase(_app: Application) -> laravel::Result<()> {
    let home = gnupg_home("allow-preset-passphrase\nmax-cache-ttl 31536000\n");
    let fingerprint = generate_key(&home);
    let key = SigningKey::new(home.to_str().unwrap(), &fingerprint).unwrap();

    assert!(
        key.check().await.is_err(),
        "a chave não deveria assinar antes do desbloqueio"
    );
    assert!(key.unlock("senha-errada").await.is_err());
    key.unlock(PASSPHRASE).await.unwrap();
    key.check().await.unwrap();

    cleanup(&home);
    Ok(())
}

#[laravel::test]
async fn unlocking_refuses_a_short_cache_ttl(_app: Application) -> laravel::Result<()> {
    let home = gnupg_home("allow-preset-passphrase\nmax-cache-ttl 21600\n");
    let fingerprint = generate_key(&home);
    let key = SigningKey::new(home.to_str().unwrap(), &fingerprint).unwrap();

    let error = key.unlock(PASSPHRASE).await.unwrap_err().to_string();

    assert!(error.contains("max-cache-ttl 31536000"), "{error}");
    cleanup(&home);
    Ok(())
}

fn gnupg_home(agent_config: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let home = std::env::temp_dir().join(format!("factory-gpg-{}-{nanos}", std::process::id()));
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(home.join("gpg-agent.conf"), agent_config).unwrap();
    home
}

fn generate_key(home: &Path) -> String {
    let status = Command::new("gpg")
        .env("GNUPGHOME", home)
        .args(["--batch", "--pinentry-mode", "loopback", "--passphrase", PASSPHRASE])
        .args([
            "--quick-gen-key",
            "Factory Test <factory-test@example.invalid>",
            "ed25519",
            "sign",
            "never",
        ])
        .output()
        .unwrap();
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));

    let listing = Command::new("gpg")
        .env("GNUPGHOME", home)
        .args(["--with-colons", "--list-secret-keys"])
        .output()
        .unwrap();
    String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("fpr:").map(|rest| rest.trim_matches(':').to_owned()))
        .unwrap()
}

fn cleanup(home: &Path) {
    let _ = Command::new("gpgconf")
        .env("GNUPGHOME", home)
        .args(["--kill", "gpg-agent"])
        .status();
    let _ = std::fs::remove_dir_all(home);
}
