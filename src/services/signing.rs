use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail, ensure};
use laravel::process::{Process, ProcessResult};
use laravel::time::ToSpan;
use serde::Deserialize;

pub const MIN_CACHE_TTL_SECS: u64 = 86_400;
pub const RECOMMENDED_CACHE_TTL_SECS: u64 = 31_536_000;

#[derive(Clone)]
pub struct SigningKey {
    home: PathBuf,
    fingerprint: String,
}

impl SigningKey {
    pub fn new(home: &str, fingerprint: &str) -> anyhow::Result<Self> {
        let fingerprint = fingerprint.trim().to_uppercase();
        ensure!(
            fingerprint.len() == 40 && fingerprint.chars().all(|c| c.is_ascii_hexdigit()),
            "Informe o fingerprint GPG completo, com 40 caracteres hexadecimais"
        );

        let home = std::fs::canonicalize(home).with_context(|| format!("Diretório GPG inexistente: {home}"))?;
        let metadata = std::fs::metadata(&home)?;
        ensure!(metadata.is_dir(), "O caminho do GNUPGHOME não é um diretório");
        ensure!(
            metadata.uid() == current_uid()? && metadata.permissions().mode() & 0o077 == 0,
            "O diretório GPG deve pertencer ao usuário atual e ter permissão 0700"
        );

        Ok(Self { home, fingerprint })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// `git -c` options that sign every commit with this key and fail instead of prompting.
    pub fn git_options(&self, wrapper_dir: &Path) -> anyhow::Result<Vec<String>> {
        std::fs::create_dir_all(wrapper_dir)?;
        let wrapper = wrapper_dir.join("gpg-noninteractive");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\nexec gpg --batch --no-tty --pinentry-mode error \"$@\"\n",
        )?;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700))?;
        // git runs inside each worktree, so a relative path to the wrapper would not resolve there.
        let wrapper = std::fs::canonicalize(&wrapper)?;

        Ok([
            format!("gpg.program={}", wrapper.display()),
            "gpg.format=openpgp".to_owned(),
            format!("user.signingkey={}!", self.fingerprint),
            "commit.gpgsign=true".to_owned(),
        ]
        .into_iter()
        .flat_map(|option| ["-c".to_owned(), option])
        .collect())
    }

    pub async fn signed(&self, repository: &Path, commit: &str) -> anyhow::Result<bool> {
        let repository = repository.display().to_string();
        let verification =
            execute(self.process(["git", "-C", repository.as_str(), "verify-commit", "--raw", commit])).await?;

        Ok(verification.successful() && has_valid_signature(&verification.error_output(), &self.fingerprint))
    }

    pub async fn unlock(&self, passphrase: &str) -> anyhow::Result<()> {
        ensure!(
            !passphrase.is_empty() && !passphrase.contains(['\r', '\n', '\0']),
            "A senha da chave deve ser um valor não vazio em uma única linha"
        );
        check_agent_config(&std::fs::read_to_string(self.home.join("gpg-agent.conf")).unwrap_or_default())?;

        let keygrip = self.keygrip().await?;
        let helper = self.preset_helper().await?;
        self.run(["gpgconf", "--reload", "gpg-agent"], "Falha ao recarregar o gpg-agent")
            .await?;
        self.run(["gpgconf", "--launch", "gpg-agent"], "Falha ao iniciar o gpg-agent")
            .await?;

        let preset = execute(
            self.process([helper.as_str(), "--preset", keygrip.as_str()])
                .input(format!("{passphrase}\n")),
        )
        .await?;
        ensure!(
            preset.successful(),
            "Falha ao carregar a senha no gpg-agent. Confira allow-preset-passphrase"
        );

        if let Err(error) = self.check().await {
            let _ = execute(self.process([helper.as_str(), "--forget", keygrip.as_str()])).await;
            return Err(error);
        }

        Ok(())
    }

    pub async fn check(&self) -> anyhow::Result<()> {
        let workdir = scratch_dir("factory-signing-check")?;
        let result = self.sign_and_verify(&workdir).await;
        let _ = std::fs::remove_dir_all(&workdir);
        result
    }

    async fn sign_and_verify(&self, workdir: &Path) -> anyhow::Result<()> {
        let wrapper = workdir.join("gpg-noninteractive");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\nexec gpg --batch --no-tty --pinentry-mode error \"$@\"\n",
        )?;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700))?;

        let repository = workdir.join("repo");
        let repository = repository.to_string_lossy().into_owned();
        let program = format!("gpg.program={}", wrapper.display());
        let key = format!("-S{}!", self.fingerprint);
        let git = |args: &[&str]| -> Vec<String> {
            [
                "git",
                "-C",
                repository.as_str(),
                "-c",
                program.as_str(),
                "-c",
                "gpg.format=openpgp",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Factory Signing Check",
                "-c",
                "user.email=signing-check@example.invalid",
            ]
            .iter()
            .chain(args)
            .map(|s| (*s).to_owned())
            .collect()
        };

        self.run(
            ["git", "init", "--quiet", "--template=", repository.as_str()],
            "Falha ao criar o repositório de teste",
        )
        .await?;
        self.run(
            git(&[
                "commit",
                "--quiet",
                "--allow-empty",
                key.as_str(),
                "-m",
                "Signing check",
            ]),
            "Falha ao assinar sem interação. Rode `laravel factory:unlock`",
        )
        .await?;

        let verification = execute(self.process(git(&["verify-commit", "--raw", "HEAD"]))).await?;
        ensure!(
            verification.successful(),
            "Falha ao validar a assinatura do commit de teste"
        );
        ensure!(
            has_valid_signature(&verification.error_output(), &self.fingerprint),
            "O commit de teste foi assinado por outra chave"
        );

        Ok(())
    }

    async fn keygrip(&self) -> anyhow::Result<String> {
        let listing = self
            .run(
                [
                    "gpg",
                    "--batch",
                    "--with-colons",
                    "--with-keygrip",
                    "--list-secret-keys",
                    self.fingerprint.as_str(),
                ],
                "Chave GPG indisponível no diretório de assinatura",
            )
            .await?;

        keygrip_for(&listing, &self.fingerprint).context("Keygrip da chave de assinatura indisponível")
    }

    async fn preset_helper(&self) -> anyhow::Result<String> {
        let libexec = self
            .run(
                ["gpgconf", "--list-dirs", "libexecdir"],
                "Falha ao localizar o libexecdir do GnuPG",
            )
            .await?;
        let helper = Path::new(libexec.trim()).join("gpg-preset-passphrase");
        ensure!(
            helper.is_file(),
            "gpg-preset-passphrase não encontrado em {}",
            helper.display()
        );

        Ok(helper.display().to_string())
    }

    async fn run<I, S>(&self, command: I, error: &str) -> anyhow::Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let result = execute(self.process(command)).await?;
        if !result.successful() {
            bail!("{error}");
        }

        Ok(result.output().into_owned())
    }

    fn process<I, S>(&self, command: I) -> Process
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let command: Vec<String> = command.into_iter().map(|s| s.as_ref().to_owned()).collect();
        let mut process = Process::new(command)
            .without_inheriting_env()
            .env("GNUPGHOME", self.home.display().to_string())
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .timeout(30.seconds());
        for name in ["PATH", "HOME", "XDG_RUNTIME_DIR"] {
            if let Ok(value) = std::env::var(name) {
                process = process.env(name, value);
            }
        }
        process
    }
}

async fn execute(process: Process) -> anyhow::Result<ProcessResult> {
    process.run().await.map_err(|error| anyhow::anyhow!(error.to_string()))
}

pub fn bitwarden_password(item_id: &str) -> anyhow::Result<String> {
    ensure!(is_uuid(item_id), "Informe o UUID do item Login do Bitwarden");

    let session = bitwarden_unlock()?;
    let result = (|| {
        bitwarden(&["sync", "--nointeraction"], &session).context("Falha ao sincronizar o cofre do Bitwarden")?;
        let payload = bitwarden(&["get", "item", item_id, "--raw", "--nointeraction"], &session)
            .context("Falha ao ler o item no Bitwarden. Confira o UUID")?;
        login_password(&payload, item_id)
    })();
    let _ = bitwarden(&["lock", "--nointeraction"], &session);

    result
}

pub fn check_agent_config(config: &str) -> anyhow::Result<()> {
    let options: Vec<(&str, &str)> = config
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            l.split_once(char::is_whitespace)
                .map_or((l, ""), |(k, v)| (k, v.trim()))
        })
        .collect();

    let preset = options.iter().any(|(k, _)| *k == "allow-preset-passphrase");
    let max_ttl = options
        .iter()
        .rev()
        .find(|(k, _)| *k == "max-cache-ttl")
        .and_then(|(_, v)| v.parse::<u64>().ok());

    ensure!(
        preset && max_ttl.is_some_and(|ttl| ttl >= MIN_CACHE_TTL_SECS),
        "O gpg-agent.conf do diretório de assinatura precisa conter:\n  allow-preset-passphrase\n  max-cache-ttl {RECOMMENDED_CACHE_TTL_SECS}\nSem isso a senha expira antes da rodada noturna (o padrão do GnuPG é 2 horas)."
    );

    Ok(())
}

pub fn keygrip_for(listing: &str, fingerprint: &str) -> Option<String> {
    let mut current = None;
    for line in listing.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        match fields.first() {
            Some(&"sec" | &"ssb") => current = None,
            Some(&"fpr") => current = fields.get(9).map(|f| (*f).to_owned()),
            Some(&"grp") if current.as_deref() == Some(fingerprint) => {
                return fields.get(9).filter(|g| g.len() == 40).map(|g| (*g).to_owned());
            }
            _ => {}
        }
    }
    None
}

pub fn has_valid_signature(status: &str, fingerprint: &str) -> bool {
    let expected = format!("[GNUPG:] VALIDSIG {fingerprint} ");
    status.lines().any(|line| line.starts_with(&expected))
}

fn bitwarden_unlock() -> anyhow::Result<String> {
    let output = bitwarden_command(&["unlock", "--raw"], None)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .output()
        .context("Instale o Bitwarden CLI (bw) e faça `bw login` uma vez")?;
    ensure!(
        output.status.success(),
        "Falha ao abrir o cofre com `bw unlock`. Confira se o `bw login` foi feito"
    );

    let session = String::from_utf8(output.stdout)?.trim().to_owned();
    ensure!(!session.is_empty(), "O Bitwarden CLI não retornou uma sessão");
    Ok(session)
}

fn bitwarden(args: &[&str], session: &str) -> anyhow::Result<String> {
    let output = bitwarden_command(args, Some(session)).stdin(Stdio::null()).output()?;
    ensure!(output.status.success(), "bw {} falhou", args[0]);
    Ok(String::from_utf8(output.stdout)?)
}

fn bitwarden_command(args: &[&str], session: Option<&str>) -> Command {
    let mut command = Command::new("bw");
    command.args(args).env_remove("BW_SESSION").env_remove("BW_PASSWORD");
    if let Some(session) = session {
        command.env("BW_SESSION", session);
    }
    command
}

fn login_password(payload: &str, item_id: &str) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct Item {
        id: String,
        #[serde(rename = "type")]
        kind: u8,
        login: Option<Login>,
    }
    #[derive(Deserialize)]
    struct Login {
        password: Option<String>,
    }

    let item: Item = serde_json::from_str(payload).context("Resposta inesperada do Bitwarden")?;
    ensure!(item.id.eq_ignore_ascii_case(item_id), "O Bitwarden retornou outro item");
    ensure!(item.kind == 1, "O item do Bitwarden precisa ser do tipo Login");

    item.login
        .and_then(|l| l.password)
        .filter(|p| !p.trim().is_empty())
        .context("O item existe, mas o campo Senha do Login está vazio")
}

fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

fn current_uid() -> anyhow::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

fn scratch_dir(prefix: &str) -> anyhow::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    std::fs::create_dir(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
    Ok(path)
}
