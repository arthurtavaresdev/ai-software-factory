use std::path::{Path, PathBuf};

/// A bubblewrap jail: the worktree mounted at `/work`, a throwaway home, read-only `/usr` and nothing
/// else from the host unless mounted explicitly. The worktree's `.git` link stays read-only so nothing
/// inside can rewrite history or reach the main repository.
#[derive(Debug, Clone)]
pub struct Sandbox {
    workspace: PathBuf,
    writable: bool,
    network: bool,
    mounts: Vec<(PathBuf, String, bool)>,
    env: Vec<(String, String)>,
}

impl Sandbox {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            writable: false,
            network: false,
            mounts: Vec::new(),
            env: Vec::new(),
        }
    }

    pub fn writable(mut self, writable: bool) -> Self {
        self.writable = writable;
        self
    }

    pub fn network(mut self, network: bool) -> Self {
        self.network = network;
        self
    }

    pub fn bind(mut self, host: impl Into<PathBuf>, target: &str) -> Self {
        self.mounts.push((host.into(), target.to_owned(), true));
        self
    }

    pub fn read_only(mut self, host: impl Into<PathBuf>, target: &str) -> Self {
        self.mounts.push((host.into(), target.to_owned(), false));
        self
    }

    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.env.push((name.to_owned(), value.to_owned()));
        self
    }

    pub fn command(&self, program: &[String]) -> Vec<String> {
        let mut args: Vec<String> = [
            "bwrap",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--setenv",
            "HOME",
            "/private-home",
            "--setenv",
            "PATH",
            "/tool:/usr/bin:/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--dir",
            "/private-home",
            "--tmpfs",
            "/tmp",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
        ]
        .map(str::to_owned)
        .to_vec();

        let workspace = self.workspace.display().to_string();
        args.extend([
            if self.writable { "--bind" } else { "--ro-bind" }.to_owned(),
            workspace,
            "/work".to_owned(),
        ]);
        let git = self.workspace.join(".git");
        if git.exists() {
            args.extend([
                "--ro-bind".to_owned(),
                git.display().to_string(),
                "/work/.git".to_owned(),
            ]);
        }
        args.extend(["--chdir".to_owned(), "/work".to_owned()]);

        // passwd and group because .NET hangs resolving the user without them; certificates and crypto
        // policies because OpenSSL on Fedora reads them even offline.
        let mut system = vec!["passwd", "group", "ssl", "pki", "crypto-policies"];
        if self.network {
            args.push("--share-net".to_owned());
            system.extend(["resolv.conf", "hosts", "nsswitch.conf"]);
        }
        for name in system {
            let path = Path::new("/etc").join(name);
            if path.exists() {
                let path = path.display().to_string();
                args.extend(["--ro-bind".to_owned(), path.clone(), path]);
            }
        }
        // nsswitch may resolve through systemd-resolved's socket while resolv.conf points at a
        // local DNS server that is not running, so names that resolve on the host would fail here.
        let resolved = Path::new("/run/systemd/resolve");
        if self.network && resolved.exists() {
            let path = resolved.display().to_string();
            args.extend(["--ro-bind".to_owned(), path.clone(), path]);
        }

        for (host, target, writable) in &self.mounts {
            args.extend([
                if *writable { "--bind" } else { "--ro-bind" }.to_owned(),
                host.display().to_string(),
                target.clone(),
            ]);
        }
        for (name, value) in &self.env {
            args.extend(["--setenv".to_owned(), name.clone(), value.clone()]);
        }

        args.push("--".to_owned());
        args.extend(program.iter().cloned());
        args
    }
}

pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}
