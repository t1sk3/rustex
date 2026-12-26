//! Printing the PDF of a document. On Linux and macOS through CUPS, which
//! both have: `lpstat` names the printers and `lp` sends the job. Windows
//! has no such command, so the PDF goes to the program that prints PDFs there.

use std::{
    path::Path,
    process::{Command, Output},
};

use anyhow::{Context as _, Result, bail, ensure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    pub name: String,
    pub is_default: bool,
}

/// How to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub printer: String,
    pub copies: u32,
    /// As people write them: `1-3, 5`. Empty for all.
    pub pages: String,
    pub two_sided: bool,
}

/// The programs that do the work, so that tests never print.
#[derive(Debug, Clone)]
pub struct Cups {
    pub lpstat: String,
    pub lp: String,
}

impl Default for Cups {
    fn default() -> Self {
        Self {
            lpstat: "lpstat".into(),
            lp: "lp".into(),
        }
    }
}

impl Cups {
    /// The printers that are set up, the default one first.
    pub fn printers(&self) -> Result<Vec<Printer>> {
        let names = run(Command::new(&self.lpstat).arg("-e"))
            .context(tr!("Printing needs CUPS, which is not there"))?;
        // Fails when there is none.
        let default = run(Command::new(&self.lpstat).arg("-d")).unwrap_or_default();
        let default = default
            .split_once(':')
            .map(|(_, name)| name.trim().to_string());
        let mut printers: Vec<_> = names
            .lines()
            .map(str::trim)
            .filter(|it| !it.is_empty())
            .map(|name| Printer {
                name: name.to_string(),
                is_default: default.as_deref() == Some(name),
            })
            .collect();
        printers.sort_by_key(|it| !it.is_default);
        Ok(printers)
    }

    /// Sends the PDF. Returns what CUPS calls the job.
    pub fn print(&self, job: &Job, pdf: &Path) -> Result<String> {
        let answer = run(Command::new(&self.lp).args(arguments(job)?).arg(pdf))?;
        // "request id is Brother-12 (1 file(s))"
        let id = answer
            .split_whitespace()
            .skip_while(|it| *it != "is")
            .nth(1);
        Ok(id.unwrap_or(tr!("the job")).to_string())
    }
}

/// For `lp`, without the file.
pub fn arguments(job: &Job) -> Result<Vec<String>> {
    ensure!(!job.printer.is_empty(), tr!("Choose a printer"));
    ensure!(
        (1..=999).contains(&job.copies),
        tr!("Copies must be between 1 and 999")
    );
    let mut arguments = vec![
        "-d".to_string(),
        job.printer.clone(),
        "-n".into(),
        job.copies.to_string(),
    ];
    let pages = tidy_pages(&job.pages)?;
    if !pages.is_empty() {
        arguments.extend(["-P".into(), pages]);
    }
    let sides = if job.two_sided {
        "sides=two-sided-long-edge"
    } else {
        "sides=one-sided"
    };
    arguments.extend(["-o".into(), sides.into()]);
    Ok(arguments)
}

/// `1-3, 5` becomes `1-3,5`. Anything else is refused, as it goes to a
/// command.
pub fn tidy_pages(pages: &str) -> Result<String> {
    let parts: Vec<_> = pages
        .split(',')
        .map(str::trim)
        .filter(|it| !it.is_empty())
        .collect();
    for part in &parts {
        let numbers: Vec<_> = part.split('-').map(str::trim).collect();
        let is_number =
            |it: &&str| !it.is_empty() && it.len() < 6 && it.bytes().all(|b| b.is_ascii_digit());
        let is_valid = match numbers[..] {
            [one] => is_number(&one),
            [from, to] => {
                is_number(&from) && is_number(&to) && from.parse::<u32>()? <= to.parse::<u32>()?
            }
            _ => false,
        };
        if !is_valid {
            bail!(tr!("Write pages as 1-3, 5"));
        }
    }
    Ok(parts
        .iter()
        .map(|it| it.split('-').map(str::trim).collect::<Vec<_>>().join("-"))
        .collect::<Vec<_>>()
        .join(","))
}

/// Hands the PDF to the program that prints PDFs on Windows, which shows its
/// own choices.
pub fn print_on_windows(pdf: &Path) -> Result<()> {
    let path = pdf.to_string_lossy().replace('\'', "''");
    let command = format!("Start-Process -FilePath '{path}' -Verb Print");
    run(ream_toolchain::hidden("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(command))
    .context(tr!("No program here prints PDF files"))?;
    Ok(())
}

fn run(command: &mut Command) -> Result<String> {
    // Answers in English, to be read here.
    let Output {
        status,
        stdout,
        stderr,
    } = command.env("LC_ALL", "C").output()?;
    let text = String::from_utf8_lossy(&stdout).into_owned();
    if !status.success() {
        let error = String::from_utf8_lossy(&stderr);
        bail!("{}", error.trim());
    }
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;

    fn job() -> Job {
        Job {
            printer: "Office".into(),
            copies: 2,
            pages: " 1 - 3, 5 ".into(),
            two_sided: true,
        }
    }

    #[test]
    fn jobs_become_arguments() {
        assert_eq!(
            arguments(&job()).unwrap(),
            [
                "-d",
                "Office",
                "-n",
                "2",
                "-P",
                "1-3,5",
                "-o",
                "sides=two-sided-long-edge"
            ]
        );
        let all = Job {
            pages: String::new(),
            two_sided: false,
            ..job()
        };
        assert!(!arguments(&all).unwrap().contains(&"-P".to_string()));
        for pages in ["3-1", "a", "1;rm -rf", "1--2", "-", "1,,x"] {
            let wrong = Job {
                pages: pages.into(),
                ..job()
            };
            assert!(arguments(&wrong).is_err(), "{pages}");
        }
        let none = Job { copies: 0, ..job() };
        assert!(arguments(&none).is_err());
    }

    /// With stand-ins for CUPS, which write down what they were asked.
    #[test]
    fn printers_are_listed_and_jobs_sent() {
        let folder = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let path = folder.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path.display().to_string()
        };
        let asked = folder.path().join("asked");
        let cups = Cups {
            lpstat: script(
                "lpstat",
                "if [ \"$1\" = -e ]; then printf 'Home\\nOffice\\n'; \
                 else echo 'system default destination: Office'; fi",
            ),
            lp: script(
                "lp",
                &format!(
                    "echo \"$@\" > '{}'; echo 'request id is Office-7 (1 file(s))'",
                    asked.display()
                ),
            ),
        };
        let printers = cups.printers().unwrap();
        assert_eq!(printers[0].name, "Office");
        assert!(printers[0].is_default && !printers[1].is_default);
        assert_eq!(
            cups.print(&job(), Path::new("/x/a.pdf")).unwrap(),
            "Office-7"
        );
        assert_eq!(
            fs::read_to_string(asked).unwrap().trim(),
            "-d Office -n 2 -P 1-3,5 -o sides=two-sided-long-edge /x/a.pdf"
        );

        let broken = Cups {
            lpstat: script("none", "echo 'lpstat: No destinations added.' >&2; exit 1"),
            ..cups
        };
        assert!(broken.printers().is_err());
    }
}
