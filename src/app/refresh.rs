use std::{io::Write, path::PathBuf};

use git2::Repository;

use crate::config::{Config, ConfigSupport};
use crate::gh::get_default_branch;
use crate::git::{PullFastForwardStatus, RepositorySupport};
use crate::mure_error::Error;
use crate::verbosity::Verbosity;

use super::list::search_mure_repo;

pub fn refresh_main(
    config: &Config,
    all: bool,
    repository: Option<String>,
    verbosity: Verbosity,
) -> Result<(), Error> {
    if all {
        refresh_all(config, verbosity)?;
    } else {
        // If no repository is specified, use the current directory
        let repo_path = get_git_repository_from_current_dir(config)?;
        let repo_path = match repository {
            Some(repo) => crate::app::path::resolve(config, &repo)?
                .to_string_lossy()
                .to_string(),
            None => repo_path.to_string_lossy().to_string(),
        };
        if let RefreshStatus::Update { message, .. } = refresh(&repo_path, verbosity)? {
            println!("{message}");
        }
    }
    Ok(())
}

pub fn get_git_repository_from_current_dir(config: &Config) -> Result<PathBuf, Error> {
    let current_dir = std::env::current_dir()?;
    let repo_git = Repository::discover_path(current_dir, &config.base_path())?;
    if let Some(path) = repo_git.parent() {
        return Ok(path.to_path_buf());
    }
    Err(Error::from_str("not a git repository"))
}

#[derive(Debug)]
pub enum RefreshStatus {
    DoNothing(Reason),
    Update {
        switch_to_default: bool,
        message: String,
    },
}

#[derive(Debug)]
pub enum Reason {
    NotGitRepository,
    NoRemote,
}

pub fn refresh_all(config: &Config, verbosity: Verbosity) -> Result<(), Error> {
    let repos = search_mure_repo(config);
    if repos.is_empty() {
        print_refresh_all_message(verbosity, "No repositories found")?;
        return Ok(());
    }
    let mut first_error = None;
    for repo in repos {
        match repo {
            Ok(mure_repo) => {
                print_refresh_all_message(
                    verbosity,
                    &format!("> Refreshing {}", mure_repo.repo.repo),
                )?;
                let result = refresh(
                    #[allow(clippy::expect_used)]
                    mure_repo
                        .absolute_path
                        .to_str()
                        .expect("failed to convert to str"),
                    verbosity,
                );
                match result {
                    Ok(status) => match status {
                        RefreshStatus::DoNothing(reason) => match reason {
                            Reason::NotGitRepository => {
                                println!("{} is not a git repository", mure_repo.repo.repo)
                            }
                            Reason::NoRemote => {
                                println!("{} has no remote", mure_repo.repo.repo)
                            }
                        },
                        RefreshStatus::Update {
                            switch_to_default,
                            message,
                        } => {
                            if switch_to_default {
                                println!("Switched to {}", mure_repo.repo.repo)
                            }
                            println!("{message}")
                        }
                    },
                    Err(e) => {
                        eprintln!("{}", e.message());
                        if first_error.is_none() {
                            first_error = Some(e);
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("{}", e.message());
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn print_refresh_all_message(verbosity: Verbosity, message: &str) -> Result<(), Error> {
    let mut stdout = std::io::stdout().lock();
    write_refresh_all_message(&mut stdout, verbosity, message)
}

fn write_refresh_all_message<W: Write>(
    writer: &mut W,
    verbosity: Verbosity,
    message: &str,
) -> Result<(), Error> {
    match verbosity {
        Verbosity::Quiet => Ok(()),
        Verbosity::Normal | Verbosity::Verbose => {
            writeln!(writer, "{message}")?;
            Ok(())
        }
    }
}

pub fn refresh(repo_path: &str, verbosity: Verbosity) -> Result<RefreshStatus, Error> {
    refresh_with_default_branch_resolver(repo_path, verbosity, get_default_branch)
}

fn refresh_with_default_branch_resolver<F>(
    repo_path: &str,
    verbosity: Verbosity,
    resolve_default_branch: F,
) -> Result<RefreshStatus, Error>
where
    F: Fn(&PathBuf) -> Result<String, Error>,
{
    let mut messages = vec![];
    if !PathBuf::from(repo_path).join(".git").exists() {
        return Ok(RefreshStatus::DoNothing(Reason::NotGitRepository));
    }

    let repo = Repository::open(repo_path)?;
    if !repo.is_remote_exists()? {
        return Ok(RefreshStatus::DoNothing(Reason::NoRemote));
    }

    let default_branch = resolve_default_branch(&repo_path.into())?;

    repo.fetch_prune()?;

    // switch to default branch if current branch is clean
    if repo.is_clean()? {
        // git switch $default_branch
        repo.switch(&default_branch)?;
        messages.push(format!("Switched to {default_branch}"));
    }

    // TODO: origin is hardcoded. If you have multiple remotes, you need to specify which one to use.
    let out = repo.pull_fast_forwarded("origin", &default_branch)?;
    match out.interpreted_to {
        PullFastForwardStatus::AlreadyUpToDate => match verbosity {
            Verbosity::Quiet => (),
            Verbosity::Normal => {
                messages.push("Already up to date".to_string());
            }
            Verbosity::Verbose => {
                messages.push("Already up to date".to_string());
                messages.push(out.raw.stderr);
                messages.push(out.raw.stdout);
            }
        },
        PullFastForwardStatus::FastForwarded => match verbosity {
            Verbosity::Quiet => (),
            Verbosity::Normal => {
                messages.push("Fast-forwarded".to_string());
            }
            Verbosity::Verbose => {
                messages.push("Fast-forwarded".to_string());
                messages.push(out.raw.stderr);
                messages.push(out.raw.stdout);
            }
        },
        PullFastForwardStatus::Abort => {
            messages.push("pull aborted: cannot fast-forward".to_string());
        }
    };

    let merged_branches = repo.merged_branches()?.interpreted_to;
    let delete_branches = merged_branches
        .iter()
        .filter(|&branch| !branch.eq(&default_branch))
        .collect::<Vec<_>>();

    for branch in delete_branches {
        repo.delete_branch(branch)?;
        messages.push(format!("Deleted branch {branch}"));
    }

    Ok(RefreshStatus::Update {
        switch_to_default: false,
        message: messages.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixture::Fixture;
    use mktemp::Temp;

    #[test]
    fn test_refresh() {
        let fixture = Fixture::create().unwrap();
        let fixture_origin = Fixture::create().unwrap();

        let origin_path = fixture_origin.repo.path().parent().unwrap();
        fixture_origin
            .create_empty_commit("initial commit")
            .unwrap();
        fixture_origin
            .repo
            .command(&["switch", "-c", "main"])
            .unwrap();
        let result = refresh(origin_path.to_str().unwrap(), Verbosity::Normal);
        match result {
            Ok(RefreshStatus::DoNothing(Reason::NoRemote)) => (),
            _ => unreachable!(),
        }

        fixture
            .repo
            .remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        fixture.repo.command(&["fetch", "origin"]).unwrap();
        fixture.repo.command(&["switch", "main"]).unwrap();
        let path = fixture.repo.path().parent().unwrap();

        let result =
            refresh_with_default_branch_resolver(path.to_str().unwrap(), Verbosity::Normal, |_| {
                Ok("main".to_string())
            });
        match result {
            Ok(RefreshStatus::Update {
                switch_to_default, ..
            }) => {
                assert!(!switch_to_default);
            }
            Ok(result) => unreachable!("{:?}", result),
            Err(e) => unreachable!("{:?}", e),
        }
        drop(fixture_origin);
        drop(fixture);
    }

    #[test]
    fn test_refresh_propagates_default_branch_resolver_error() {
        let fixture = Fixture::create().unwrap();
        fixture
            .repo
            .remote("origin", "https://github.com/kitsuyui/mure.git")
            .unwrap();
        let path = fixture.repo.path().parent().unwrap();

        let result =
            refresh_with_default_branch_resolver(path.to_str().unwrap(), Verbosity::Normal, |_| {
                Err(Error::from_str("default branch unavailable"))
            });

        assert_eq!(
            result.unwrap_err().to_string(),
            "default branch unavailable"
        );
    }

    #[test]
    fn test_not_git_repository() {
        let temp_dir = Temp::new_dir().expect("failed to create temp dir");
        let path = temp_dir
            .as_path()
            .as_os_str()
            .to_str()
            .expect("failed to get path");

        let result = refresh(path, Verbosity::Normal).unwrap();
        match result {
            RefreshStatus::DoNothing(Reason::NotGitRepository) => {}
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_no_remote() {
        let fixture = Fixture::create().unwrap();
        let path = fixture.repo.path().parent().unwrap();

        let result = refresh(path.to_str().unwrap(), Verbosity::Normal).unwrap();
        match result {
            RefreshStatus::DoNothing(Reason::NoRemote) => {}
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_refresh_all() {
        let temp_dir = Temp::new_dir().expect("failed to create temp dir");

        let config: Config = toml::from_str(
            format!(
                r#"
            [core]
            base_dir = "{}"

            [github]
            username = "kitsuyui"

            [shell]
            cd_shims = "mucd"
        "#,
                temp_dir.to_str().unwrap()
            )
            .as_str(),
        )
        .unwrap();
        let repos = search_mure_repo(&config);
        assert_eq!(repos.len(), 0);
        crate::app::clone::clone(
            &config,
            "https://github.com/kitsuyui/mure",
            Verbosity::Normal,
        )
        .unwrap();

        refresh_all(&config, Verbosity::Verbose).unwrap();
    }

    #[test]
    fn test_refresh_main_returns_refresh_error() {
        let temp_dir = Temp::new_dir().expect("failed to create temp dir");

        let config: Config = toml::from_str(
            format!(
                r#"
            [core]
            base_dir = "{}"

            [github]
            username = "kitsuyui"

            [shell]
            cd_shims = "mucd"
        "#,
                temp_dir.to_str().unwrap()
            )
            .as_str(),
        )
        .unwrap();
        let store = config.repo_store_path("github.com", "kitsuyui", "mure");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        // the default branch can't be resolved for a remote outside of GitHub
        Repository::init(&store)
            .unwrap()
            .remote("origin", "/nonexistent")
            .unwrap();
        let work = config.repo_work_path("github.com", "kitsuyui", "mure");
        std::fs::create_dir_all(work.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&store, work).unwrap();

        let repository = Some("mure".to_string());
        assert!(refresh_main(&config, false, repository, Verbosity::Normal).is_err());
        assert!(refresh_main(&config, true, None, Verbosity::Normal).is_err());
    }

    #[test]
    fn test_refresh_all_message_is_hidden_in_quiet_mode() {
        let mut output = Vec::new();

        write_refresh_all_message(&mut output, Verbosity::Quiet, "No repositories found").unwrap();

        assert!(output.is_empty());
    }

    #[test]
    fn test_refresh_all_message_is_printed_in_normal_mode() {
        let mut output = Vec::new();

        write_refresh_all_message(&mut output, Verbosity::Normal, "> Refreshing mure").unwrap();

        assert_eq!(String::from_utf8(output).unwrap(), "> Refreshing mure\n");
    }
}
