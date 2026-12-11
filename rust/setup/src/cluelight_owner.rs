//! What a ClueHost setup may stop, end or delete: only what is ClueHost's or a host it replaces,
//! never stock Rubylight's.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` section 6.3 in the
//! ClueHost repository. ClueHost keeps Rubylight's executable names (`butterpollo.exe`,
//! `butterpollo-service.exe`), so a file name says nothing about whose a program is:
//!
//! - A service is ClueHost's by its name (`cluelight_identity::SERVICE` or
//!   `SIDE_BY_SIDE_SERVICE`). Any other service that runs `butterpollo-service.exe` is stock
//!   Rubylight's (`ApolloService`, `RubylightService`), and is never stopped or deleted.
//! - A process is ClueHost's when its program lies in a ClueHost folder. Only those are ended,
//!   by path; the hosts a full installation replaces (Sunshine, Apollo, Vibepollo) are still
//!   ended by their own executable names (`install::HOST_PROCESSES`).
use crate::host_service;
use std::path::{Path, PathBuf};

/// Whether the service `name`, which runs `program`, is stock Rubylight's: not one of
/// ClueHost's names, yet running Rubylight's service program.
pub fn stock_rubylight_service(name: &str, program: Option<&Path>) -> bool {
    !is_cluehost_service(name) && program.is_some_and(host_service::our_service)
}

fn is_cluehost_service(name: &str) -> bool {
    [host_service::DEFAULT, host_service::SIDE_BY_SIDE]
        .iter()
        .any(|ours| ours.eq_ignore_ascii_case(name))
}

/// The services a full installation stops before it changes anything: ClueHost's own service
/// `own` first (upstream's own service, `ApolloService`, was in `planned` itself), then the
/// planned ones, less any that is stock Rubylight's.
pub fn services_to_stop(
    planned: &[&'static str],
    own: &'static str,
    program: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<&'static str> {
    std::iter::once(own)
        .chain(planned.iter().copied().filter(|name| *name != own))
        .filter(|name| !stock_rubylight_service(name, program(name).as_deref()))
        .collect()
}

/// The earlier hosts' services a replacing installation deletes: every one of `old` but
/// ClueHost's `own` and stock Rubylight's.
pub fn services_to_delete(
    old: &[&'static str],
    own: &str,
    program: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<&'static str> {
    old.iter()
        .copied()
        .filter(|name| *name != own)
        .filter(|name| !stock_rubylight_service(name, program(name).as_deref()))
        .collect()
}

/// Whether `program` lies in `folder`: with the separator, so `...\ClueHost` never matches
/// `...\ClueLight`, and with verbatim prefixes (`\\?\`) and case ignored.
pub fn inside(program: &Path, folder: &Path) -> bool {
    fn plain(path: &Path) -> String {
        let text = path.display().to_string().replace('/', "\\");
        let text = match text.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned(),
        };
        text.to_ascii_lowercase()
    }
    let folder = plain(folder);
    let folder = folder.trim_end_matches('\\');
    !folder.is_empty() && plain(program).starts_with(&format!("{folder}\\"))
}

/// Ends every process whose program lies in one of `folders`, but this one. Returns the
/// programs it ended. Processes it cannot open or read are left alone.
pub fn end_processes_in(folders: &[&Path]) -> Vec<PathBuf> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
                QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
            },
        },
    };
    use windows::core::PWSTR;
    let mut ended = Vec::new();
    if folders.is_empty() {
        return ended;
    }
    // SAFETY: plain Win32 calls; every handle opened here is closed here, and the buffers
    // outlive the calls that fill them.
    unsafe {
        let me = GetCurrentProcessId();
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return ended;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != me {
                let access =
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
                if let Ok(process) = OpenProcess(access, false, pid) {
                    let mut buffer = [0u16; 32_768];
                    let mut length = buffer.len() as u32;
                    if QueryFullProcessImageNameW(
                        process,
                        PROCESS_NAME_WIN32,
                        PWSTR(buffer.as_mut_ptr()),
                        &mut length,
                    )
                    .is_ok()
                    {
                        let program =
                            PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize]));
                        if folders.iter().any(|folder| inside(&program, folder))
                            && TerminateProcess(process, 1).is_ok()
                        {
                            let _ = WaitForSingleObject(process, 10_000);
                            ended.push(program);
                        }
                    }
                    let _ = CloseHandle(process);
                }
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    for program in &ended {
        crate::log::line(format!("ended {}", program.display()));
    }
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programs(name: &str) -> Option<PathBuf> {
        match name {
            // Stock Rubylight, installed normally.
            "ApolloService" => Some(PathBuf::from(
                r"C:\Program Files\Rubylight\butterpollo-service.exe",
            )),
            "SunshineService" => Some(PathBuf::from(r"C:\Sunshine\tools\sunshinesvc.exe")),
            "ClueLight" => Some(PathBuf::from(
                r"C:\Program Files\ClueHost\butterpollo-service.exe",
            )),
            _ => None,
        }
    }

    #[test]
    fn a_service_is_stock_rubylights_by_its_program_unless_it_has_a_cluehost_name() {
        let stock = Path::new(r"C:\Program Files\Rubylight\butterpollo-service.exe");
        assert!(stock_rubylight_service("ApolloService", Some(stock)));
        assert!(stock_rubylight_service("RubylightService", Some(stock)));
        assert!(!stock_rubylight_service(host_service::DEFAULT, Some(stock)));
        assert!(!stock_rubylight_service(
            host_service::SIDE_BY_SIDE,
            Some(stock)
        ));
        // Apollo and Vibepollo also call their service ApolloService.
        let apollo = Path::new(r"C:\Program Files\Apollo\tools\sunshinesvc.exe");
        assert!(!stock_rubylight_service("ApolloService", Some(apollo)));
        assert!(!stock_rubylight_service("ApolloService", None));
    }

    #[test]
    fn a_full_installation_stops_its_own_service_and_never_stock_rubylights() {
        let planned = crate::detect::OLD_SERVICES;
        let stop = services_to_stop(&planned, host_service::DEFAULT, programs);
        assert_eq!(stop[0], host_service::DEFAULT);
        assert!(!stop.contains(&"ApolloService"), "{stop:?}");
        assert!(stop.contains(&"SunshineService"), "{stop:?}");
        // The C++ ClueHost's service is a previous host's (crate::cluehost_migration).
        assert!(stop.contains(&"ClueHostService"), "{stop:?}");
        let side = services_to_stop(
            &[host_service::SIDE_BY_SIDE],
            host_service::SIDE_BY_SIDE,
            programs,
        );
        assert_eq!(side, [host_service::SIDE_BY_SIDE]);
        // Apollo's own ApolloService is still taken over.
        let apollo = |name: &str| {
            (name == "ApolloService")
                .then(|| PathBuf::from(r"C:\Program Files\Apollo\tools\sunshinesvc.exe"))
        };
        assert!(
            services_to_stop(&planned, host_service::DEFAULT, apollo).contains(&"ApolloService")
        );
    }

    #[test]
    fn a_replacing_installation_deletes_earlier_hosts_services_only() {
        let delete = services_to_delete(
            &crate::detect::OLD_SERVICES,
            host_service::DEFAULT,
            programs,
        );
        assert!(!delete.contains(&"ApolloService"), "{delete:?}");
        assert!(!delete.contains(&host_service::DEFAULT));
        assert!(delete.contains(&"SunshineService"));
        assert!(delete.contains(&"ClueHostService"));
    }

    #[test]
    fn a_program_is_inside_a_folder_by_its_whole_path() {
        let folder = Path::new(r"C:\Program Files\ClueHost");
        assert!(inside(
            Path::new(r"C:\Program Files\ClueHost\butterpollo.exe"),
            folder
        ));
        assert!(inside(
            Path::new(r"\\?\c:\program files\cluehost\tools\x.exe"),
            folder
        ));
        assert!(inside(
            Path::new(r"C:\Program Files\ClueHost\butterpollo.exe"),
            Path::new(r"C:\Program Files\ClueHost\")
        ));
        assert!(!inside(
            Path::new(r"C:\Program Files\ClueLight\butterpollo.exe"),
            folder
        ));
        assert!(!inside(
            Path::new(r"C:\Program Files\Rubylight\butterpollo.exe"),
            folder
        ));
        assert!(!inside(Path::new(r"C:\Program Files\ClueHost"), folder));
        assert!(!inside(Path::new(r"C:\x.exe"), Path::new("")));
    }

    /// The setup's install, replace and uninstall code names none of stock Rubylight's services,
    /// programs or folders, ends no process by Rubylight's executable names and stops or deletes
    /// services only through this module.
    #[test]
    fn the_setup_never_acts_on_stock_rubylight_by_name() {
        let install = include_str!("install.rs").replace("\r\n", "\n");
        let uninstall = include_str!("uninstall.rs").replace("\r\n", "\n");
        let processes = install
            .split("pub const OWN_PROCESSES")
            .nth(1)
            .and_then(|rest| rest.split("const SERVICE_DISPLAY_NAME").next())
            .unwrap();
        for stock in [
            "butterpollo.exe",
            "butterpollo-service.exe",
            "Start Rubylight.exe",
            "Start Butterpollo.exe",
        ] {
            assert!(!processes.contains(stock), "{stock} is ended by name");
        }
        for code in [&install, &uninstall] {
            for stock in [
                "\"ApolloService\"",
                "\"RubylightService\"",
                "\"Rubylight\"",
                "\"Butterpollo\"",
                "ButterpolloRust",
                "OWN_PROCESSES)",
            ] {
                assert!(!code.contains(stock), "the setup names {stock}");
            }
        }
        assert!(install.contains("crate::cluelight_owner::services_to_stop("));
        assert!(install.contains("crate::cluelight_owner::services_to_delete("));
        assert!(!install.contains("for old in OLD_SERVICES"));
        assert!(install.contains("crate::cluelight_owner::end_processes_in("));
        assert!(uninstall.contains("crate::cluelight_owner::end_processes_in("));
        let earlier = include_str!("uninstall/files.rs");
        assert!(!earlier.contains("join(\"ButterpolloRust\")"));
    }
}
