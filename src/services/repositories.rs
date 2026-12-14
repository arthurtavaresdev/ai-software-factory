use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};

/// A repository the factory develops in. The name is the folder name, which is what a `repo:<name>`
/// tag on a ticket refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub name: String,
    pub path: PathBuf,
    pub base_branch: String,
}

impl Repository {
    pub fn new(path: impl Into<PathBuf>, base_branch: &str) -> anyhow::Result<Self> {
        let path = path.into();
        let Some(name) = path
            .components()
            .next_back()
            .and_then(|c| c.as_os_str().to_str())
            .map(str::to_lowercase)
            .filter(|name| !name.is_empty() && name != "." && name != "..")
        else {
            bail!("não foi possível tirar o nome do repositório de {}", path.display());
        };

        Ok(Self {
            name,
            path,
            base_branch: base_branch.to_owned(),
        })
    }
}

/// Reads `FACTORY_REPOSITORY_PATH`: paths separated by `;`, each optionally followed by `@<branch>` to
/// override `FACTORY_BASE_BRANCH`. The first one is the default for tickets without a `repo:` tag.
/// A folder that is not itself a repository stands for every main checkout directly inside it, in name
/// order; a repository also listed on its own keeps its own entry, position and branch.
pub fn parse(value: Option<&str>, default_base: &str) -> anyhow::Result<Vec<Repository>> {
    let mut entries: Vec<(Repository, bool)> = Vec::new();

    for entry in value
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        let (path, base) = match entry.rsplit_once('@') {
            Some((path, branch)) if !branch.trim().is_empty() => (path.trim(), branch.trim()),
            Some(_) => bail!("A entrada \"{entry}\" de FACTORY_REPOSITORY_PATH tem @ sem o nome da branch"),
            None => (entry, default_base),
        };
        let path = Path::new(path);
        if path.is_dir() && !path.join(".git").exists() {
            for checkout in checkouts_in(path)? {
                entries.push((Repository::new(checkout, base)?, false));
            }
        } else {
            entries.push((Repository::new(path, base)?, true));
        }
    }

    let listed: Vec<String> = entries
        .iter()
        .filter(|(_, explicit)| *explicit)
        .map(|(r, _)| r.name.clone())
        .collect();
    let mut repositories: Vec<Repository> = Vec::new();
    for (repository, explicit) in entries {
        if !explicit && listed.contains(&repository.name) {
            continue;
        }
        if let Some(existing) = repositories.iter().find(|r| r.name == repository.name) {
            bail!(
                "FACTORY_REPOSITORY_PATH tem dois repositórios com o nome {}: {} e {}",
                repository.name,
                existing.path.display(),
                repository.path.display()
            );
        }
        repositories.push(repository);
    }

    Ok(repositories)
}

/// The main checkouts directly inside a folder: a `.git` folder, not the `.git` file of a linked worktree.
fn checkouts_in(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut checkouts: Vec<PathBuf> = std::fs::read_dir(folder)
        .with_context(|| format!("não foi possível ler a pasta {}", folder.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.join(".git").is_dir())
        .collect();
    checkouts.sort();
    if checkouts.is_empty() {
        bail!(
            "A pasta {} de FACTORY_REPOSITORY_PATH não tem nenhum repositório git",
            folder.display()
        );
    }

    Ok(checkouts)
}

pub fn names(repositories: &[Repository]) -> Vec<String> {
    repositories.iter().map(|r| r.name.clone()).collect()
}
