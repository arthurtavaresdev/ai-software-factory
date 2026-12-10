use laravel::console::{Console, command};

use crate::config::factory::Signing;
use crate::services::signing::{SigningKey, bitwarden_password};

/// Load the signing key passphrase from Bitwarden into the dedicated gpg-agent.
#[command("factory:unlock")]
pub async fn unlock(
    /// Type the key passphrase instead of reading it from Bitwarden.
    #[arg(long)]
    manual: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let config = laravel::config();
    let signing = config.section::<Signing>();
    let key = signing_key(signing)?;

    let passphrase = if manual {
        console.password("Senha da chave GPG").required(true).await?
    } else {
        let item = signing
            .bitwarden_item
            .clone()
            .ok_or_else(|| laravel::Error::msg("Configure FACTORY_SIGNING_BITWARDEN_ITEM ou use --manual"))?;
        console.info("Abrindo o cofre do Bitwarden. Digite a senha mestra quando o bw pedir.");
        tokio::task::spawn_blocking(move || bitwarden_password(&item))
            .await
            .map_err(failure)?
            .map_err(failure)?
    };

    key.unlock(&passphrase).await.map_err(failure)?;
    console.success(format!(
        "Chave {} desbloqueada. Commits serão assinados sem interação até o gpg-agent reiniciar.",
        key.fingerprint()
    ));

    Ok(0)
}

/// Sign and verify a throwaway commit to confirm unattended signing works.
#[command("factory:signing-check")]
pub async fn signing_check(console: &mut Console) -> laravel::Result<u8> {
    let config = laravel::config();
    let key = signing_key(config.section::<Signing>())?;

    match key.check().await {
        Ok(()) => {
            console.success(format!("Assinatura sem interação disponível com {}", key.fingerprint()));
            Ok(0)
        }
        Err(error) => {
            console.error(format!("Assinatura indisponível: {error}"));
            Ok(1)
        }
    }
}

fn signing_key(signing: &Signing) -> laravel::Result<SigningKey> {
    let home = signing
        .gnupg_home
        .as_deref()
        .ok_or_else(|| laravel::Error::msg("Configure FACTORY_SIGNING_GNUPGHOME"))?;
    let fingerprint = signing
        .fingerprint
        .as_deref()
        .ok_or_else(|| laravel::Error::msg("Configure FACTORY_SIGNING_FINGERPRINT"))?;

    SigningKey::new(home, fingerprint).map_err(failure)
}

fn failure(error: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}
