use std::path::{Path, PathBuf};

use anyhow::bail;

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
pub fn parse(value: Option<&str>, default_base: &str) -> anyhow::Result<Vec<Repository>> {
    let mut repositories: Vec<Repository> = Vec::new();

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
        let repository = Repository::new(Path::new(path), base)?;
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

pub fn names(repositories: &[Repository]) -> Vec<String> {
    repositories.iter().map(|r| r.name.clone()).collect()
}
