//! `tokenwhor-rs service install|uninstall|status`, ported 1:1 from
//! `apps/cli/src/commands/service.ts` (launchd on macOS and scheduling hints
//! on other platforms). The agent label stays `sh.tokenwhor.sync` so an
//! installation replaces — not duplicates — the TS tool's agent.

use std::path::{Path, PathBuf};

use tokenwhor_store::data_dir;

pub const SERVICE_LABEL: &str = "sh.tokenwhor.sync";

/// - `every`: a fixed interval in SECONDS. launchd does not count time the
///   Mac spends asleep, so this is only dependable for short intervals.
/// - `daily`: once a day at a wall-clock time. A run missed because the Mac
///   was asleep happens when it wakes (several missed days become one run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    Every(u64),
    Daily { hour: u32, minute: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    pub label: String,
    pub program: Vec<String>,
    pub schedule: Schedule,
    pub log_path: PathBuf,
    pub env: Vec<(String, String)>,
}

pub const DEFAULT_DAILY: (u32, u32) = (12, 0);

fn pad2(n: u32) -> String {
    format!("{n:02}")
}

pub fn describe_schedule(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Daily { hour, minute } => format!(
            "daily at {}:{} (or when the Mac wakes, if it was asleep or off)",
            pad2(*hour),
            pad2(*minute)
        ),
        Schedule::Every(seconds) => {
            let minutes = (*seconds as f64 / 60.0).round() as u64;
            format!("every {minutes} minutes")
        }
    }
}

/// `--every=<minutes>` or `--daily=HH:MM`; daily at noon when neither is
/// given (TS `parseSchedule`, service.ts:36). `Err` carries the TS message.
pub fn parse_schedule(args: &[String]) -> Result<Schedule, String> {
    let every = args
        .iter()
        .find(|a| a.starts_with("--every="))
        .map(|a| &a[8..]);
    let daily = args
        .iter()
        .find(|a| a.as_str() == "--daily" || a.starts_with("--daily="));
    if let (Some(_), Some(_)) = (every, daily) {
        return Err("use --every or --daily, not both".to_string());
    }
    if let Some(every) = every {
        let minutes: i64 = every.trim().parse().unwrap_or(i64::MIN);
        if minutes >= 5 {
            return Ok(Schedule::Every((minutes as u64) * 60));
        }
        return Err("--every needs whole minutes, 5 or more".to_string());
    }
    let Some(daily) = daily else {
        return Ok(Schedule::Daily {
            hour: DEFAULT_DAILY.0,
            minute: DEFAULT_DAILY.1,
        });
    };
    if daily.as_str() == "--daily" {
        return Ok(Schedule::Daily {
            hour: DEFAULT_DAILY.0,
            minute: DEFAULT_DAILY.1,
        });
    }
    let time = &daily[8..];
    let mut parts = time.splitn(2, ':');
    let (hour, minute) = (parts.next(), parts.next());
    let valid = |s: Option<&str>, max: u32| -> Option<u32> {
        let s = s?;
        if (s.len() == 2 || (max == 23 && (1..=2).contains(&s.len())))
            && let Ok(n) = s.parse::<u32>()
            && n < max
        {
            return Some(n);
        }
        None
    };
    match (valid(hour, 24), valid(minute, 60)) {
        (Some(hour), Some(minute)) => Ok(Schedule::Daily { hour, minute }),
        _ => Err("--daily needs a time like 12:00 (24-hour)".to_string()),
    }
}

fn schedule_xml(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Daily { hour, minute } => format!(
            "  <key>StartCalendarInterval</key>\n  <dict>\n    <key>Hour</key>\n    <integer>{hour}</integer>\n    <key>Minute</key>\n    <integer>{minute}</integer>\n  </dict>"
        ),
        Schedule::Every(seconds) => {
            format!("  <key>StartInterval</key>\n  <integer>{seconds}</integer>")
        }
    }
}

/// `&` first so an escaped entity is never double-escaped (TS `xml`).
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// launchd runs the agent at login (RunAtLoad) and then on the schedule.
pub fn launch_agent_plist(spec: &ServiceSpec) -> String {
    let args = spec
        .program
        .iter()
        .map(|a| format!("    <string>{}</string>", xml(a)))
        .collect::<Vec<_>>()
        .join("\n");
    let env = spec
        .env
        .iter()
        .map(|(k, v)| format!("    <key>{}</key>\n    <string>{}</string>", xml(k), xml(v)))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
{args}
  </array>
  <key>RunAtLoad</key>
  <true/>
{schedule}
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>{env_section}
</dict>
</plist>
"#,
        label = xml(&spec.label),
        args = args,
        schedule = schedule_xml(&spec.schedule),
        log = xml(&spec.log_path.to_string_lossy()),
        env_section = if env.is_empty() {
            String::new()
        } else {
            format!("\n  <key>EnvironmentVariables</key>\n  <dict>\n{env}\n  </dict>")
        },
    )
}

pub fn plist_path() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{SERVICE_LABEL}.plist"))
}

/// Only variables that change where tokenwhor looks; launchd gives an agent
/// almost no environment.
fn carried_env() -> Vec<(String, String)> {
    [
        "TOKENWHOR_CONFIG_DIR",
        "TOKENWHOR_DATA_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "TOKENWHOR_ACCOUNT_MAPPINGS",
    ]
    .iter()
    .filter_map(|key| {
        std::env::var(key)
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| (key.to_string(), v))
    })
    .collect()
}

fn spec(schedule: Schedule) -> ServiceSpec {
    ServiceSpec {
        label: SERVICE_LABEL.to_string(),
        schedule,
        env: carried_env(),
        log_path: data_dir().join("sync.log"),
        program: vec![
            std::env::current_exe()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| "tokenwhor-rs".to_string()),
            "sync".to_string(),
        ],
    }
}

/// What is actually installed, so `status` never reports the default as if
/// it were the setting (TS `readInstalledSchedule`).
pub fn read_installed_schedule(path: &Path) -> Option<Schedule> {
    let text = std::fs::read_to_string(path).ok()?;
    if let Some(pos) = text.find("<key>StartInterval</key>") {
        let rest = &text[pos..];
        if let Some(start) = rest.find("<integer>") {
            let end = rest[start..].find("</integer>")? + start;
            let n: u64 = rest[start + 9..end].trim().parse().ok()?;
            return Some(Schedule::Every(n));
        }
        return None;
    }
    let hour_at = text.find("<key>Hour</key>")?;
    let minute_at = text.find("<key>Minute</key>")?;
    let int_after = |from: usize| -> Option<u32> {
        let rest = &text[from..];
        let start = rest.find("<integer>")? + 9;
        let end = rest.find("</integer>")?;
        rest[start..end].trim().parse().ok()
    };
    Some(Schedule::Daily {
        hour: int_after(hour_at)?,
        minute: int_after(minute_at)?,
    })
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    std::process::Command::new("launchctl").args(args).output()
}

/// `gui/<uid>` — the TS `process.getuid() ?? 501`; `id -u` is the portable
/// ask, with the TS's 501 fallback.
#[cfg(target_os = "macos")]
fn domain() -> String {
    let uid = std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|uid| !uid.is_empty())
        .unwrap_or_else(|| "501".to_string());
    format!("gui/{uid}")
}

#[cfg(target_os = "macos")]
pub fn run_service(rest: &[String]) -> i32 {
    use std::os::unix::fs::PermissionsExt;

    let (sub, schedule_args) = match rest.split_first() {
        Some((sub, schedule_args)) => (sub.as_str(), schedule_args),
        None => ("", &[][..]),
    };
    let schedule = match parse_schedule(schedule_args) {
        Ok(schedule) => schedule,
        Err(message) => {
            eprintln!("tokenwhor: {message}");
            return 2;
        }
    };
    let s = spec(schedule);
    let plist = plist_path();
    match sub {
        "install" => {
            if let Err(err) = std::fs::create_dir_all(data_dir()) {
                eprintln!("tokenwhor: {err}");
                return 1;
            }
            let _ = std::fs::set_permissions(data_dir(), std::fs::Permissions::from_mode(0o700));
            if let Some(parent) = plist.parent()
                && let Err(err) = std::fs::create_dir_all(parent)
            {
                eprintln!("tokenwhor: {err}");
                return 1;
            }
            if let Err(err) = std::fs::write(&plist, launch_agent_plist(&s)) {
                eprintln!("tokenwhor: {err}");
                return 1;
            }
            let _ = std::fs::set_permissions(&plist, std::fs::Permissions::from_mode(0o644));
            let _ = launchctl(&["bootout", &format!("{}/{}", domain(), SERVICE_LABEL)]);
            match launchctl(&["bootstrap", &domain(), &plist.to_string_lossy()]) {
                Ok(out) if out.status.success() => {}
                Ok(out) => {
                    eprintln!(
                        "tokenwhor: launchctl could not load the agent: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                    return 1;
                }
                Err(err) => {
                    eprintln!("tokenwhor: launchctl could not load the agent: {err}");
                    return 1;
                }
            }
            println!("installed {}", plist.display());
            println!(
                "syncs at login and {}; log: {}",
                describe_schedule(&schedule),
                s.log_path.display()
            );
            0
        }
        "uninstall" => {
            let _ = launchctl(&["bootout", &format!("{}/{}", domain(), SERVICE_LABEL)]);
            let _ = std::fs::remove_file(&plist);
            println!("automatic sync removed");
            0
        }
        "status" => {
            let loaded = launchctl(&["print", &format!("{}/{}", domain(), SERVICE_LABEL)])
                .map(|out| out.status.success())
                .unwrap_or(false);
            if loaded {
                println!("running");
            } else if plist.exists() {
                println!("installed but not loaded");
            } else {
                println!("not installed");
            }
            if loaded {
                println!(
                    "runs at login and {}",
                    describe_schedule(&read_installed_schedule(&plist).unwrap_or(schedule))
                );
            }
            if s.log_path.exists()
                && let Ok(text) = std::fs::read_to_string(&s.log_path)
            {
                let lines: Vec<&str> = text.trim_end().lines().collect();
                let tail = if lines.len() > 4 {
                    &lines[lines.len() - 4..]
                } else {
                    &lines[..]
                };
                println!(
                    "last log lines ({}):\n{}",
                    s.log_path.display(),
                    tail.join("\n")
                );
            }
            0
        }
        _ => {
            eprintln!(
                "usage: tokenwhor service <install|uninstall|status> [--daily=HH:MM | --every=<minutes>]"
            );
            2
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn run_service(rest: &[String]) -> i32 {
    let (sub, schedule_args) = match rest.split_first() {
        Some((sub, schedule_args)) => (sub.as_str(), schedule_args),
        None => ("", &[][..]),
    };
    let schedule = match parse_schedule(schedule_args) {
        Ok(schedule) => schedule,
        Err(message) => {
            eprintln!("tokenwhor: {message}");
            return 2;
        }
    };
    let s = spec(schedule);
    let when = match &schedule {
        Schedule::Daily { hour, minute } => format!("{minute} {hour} * * *"),
        Schedule::Every(seconds) => {
            let minutes = (*seconds as f64 / 60.0).round() as u64;
            format!("*/{minutes} * * * *")
        }
    };
    let run = format!("{} >> {} 2>&1", s.program.join(" "), s.log_path.display());
    println!(
        "Automatic sync is installed with launchd on macOS only. On this system add to crontab:\n"
    );
    println!("  @reboot {run}");
    println!("  {when} {run}");
    if sub == "install" || sub == "status" || sub == "uninstall" {
        0
    } else {
        2
    }
}

#[cfg(windows)]
pub fn run_service(rest: &[String]) -> i32 {
    let (sub, schedule_args) = rest
        .split_first()
        .map_or(("", &[][..]), |(sub, args)| (sub.as_str(), args));
    let schedule = match parse_schedule(schedule_args) {
        Ok(schedule) => schedule,
        Err(message) => {
            eprintln!("tokenwhor: {message}");
            return 2;
        }
    };
    let s = spec(schedule);
    let trigger = match schedule {
        Schedule::Daily { hour, minute } => format!("Daily at {hour:02}:{minute:02}"),
        Schedule::Every(seconds) => {
            format!("At log on, repeating every {} minutes", seconds / 60)
        }
    };
    println!("Use Windows Task Scheduler to set up automatic sync.");
    println!("  Program/script: {}", s.program[0]);
    println!("  Add arguments: {}", s.program[1]);
    println!("  Trigger: {trigger}");
    match sub {
        "install" | "status" | "uninstall" => 0,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn schedules_parse_with_the_ts_rules() {
        assert_eq!(
            parse_schedule(&args(&[])),
            Ok(Schedule::Daily {
                hour: 12,
                minute: 0
            })
        );
        assert_eq!(
            parse_schedule(&args(&["--daily"])),
            Ok(Schedule::Daily {
                hour: 12,
                minute: 0
            })
        );
        assert_eq!(
            parse_schedule(&args(&["--daily=09:05"])),
            Ok(Schedule::Daily { hour: 9, minute: 5 })
        );
        assert_eq!(
            parse_schedule(&args(&["--every=5"])),
            Ok(Schedule::Every(300))
        );
        assert_eq!(
            parse_schedule(&args(&["--every=4"])),
            Err("--every needs whole minutes, 5 or more".to_string())
        );
        assert_eq!(
            parse_schedule(&args(&["--daily=25:00"])),
            Err("--daily needs a time like 12:00 (24-hour)".to_string())
        );
        assert_eq!(
            parse_schedule(&args(&["--daily=12:60"])),
            Err("--daily needs a time like 12:00 (24-hour)".to_string())
        );
        assert_eq!(
            parse_schedule(&args(&["--every=10", "--daily=12:00"])),
            Err("use --every or --daily, not both".to_string())
        );
    }

    #[test]
    fn the_plist_is_the_ts_document() {
        let s = ServiceSpec {
            label: SERVICE_LABEL.to_string(),
            program: vec!["/bin/tokenwhor-rs".into(), "sync".into()],
            schedule: Schedule::Daily {
                hour: 12,
                minute: 0,
            },
            log_path: PathBuf::from("/tmp/sync.log"),
            env: vec![("TOKENWHOR_DATA_DIR".into(), "/tmp/tw&<d>".into())],
        };
        let plist = launch_agent_plist(&s);
        assert!(plist.contains("<string>sh.tokenwhor.sync</string>"));
        assert!(
            plist.contains("    <string>/bin/tokenwhor-rs</string>\n    <string>sync</string>")
        );
        assert!(plist.contains("<key>StartCalendarInterval</key>"));
        assert!(plist.contains("<integer>12</integer>"));
        assert!(plist.contains("/tmp/tw&amp;&lt;d&gt;"));
        // an interval schedule uses StartInterval instead
        let mut every = s.clone();
        every.schedule = Schedule::Every(300);
        assert!(
            launch_agent_plist(&every)
                .contains("<key>StartInterval</key>\n  <integer>300</integer>")
        );
        // and an empty env omits the dict entirely
        let mut bare = s;
        bare.env = Vec::new();
        assert!(!launch_agent_plist(&bare).contains("EnvironmentVariables"));
    }

    #[test]
    fn installed_schedules_round_trip_through_the_plist_text() {
        for schedule in [Schedule::Every(300), Schedule::Daily { hour: 9, minute: 5 }] {
            let s = ServiceSpec {
                label: SERVICE_LABEL.to_string(),
                program: vec!["tokenwhor-rs".into(), "sync".into()],
                schedule,
                log_path: PathBuf::from("/tmp/sync.log"),
                env: vec![],
            };
            assert_eq!(
                read_installed_schedule_seed(&launch_agent_plist(&s)),
                Some(schedule)
            );
        }
    }

    fn read_installed_schedule_seed(text: &str) -> Option<Schedule> {
        let path = std::env::temp_dir().join(format!("tw-plist-test-{}.plist", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let found = read_installed_schedule(&path);
        let _ = std::fs::remove_file(&path);
        found
    }
}
