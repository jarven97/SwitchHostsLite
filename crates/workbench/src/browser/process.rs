//! Browser process discovery, spawning, graceful stop, and temp cleanup.

use std::{
    collections::HashSet,
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime},
};

use super::rules::{has_tile_mark, launch_args, user_data_arg};
#[cfg(windows)]
use super::rules::{default_user_data_dir, user_data_dir};
use super::{BrowserKind, BrowserProfile};
#[cfg(any(unix, test))]
use super::ProfileMode;

/// How long the Windows stop waits for the browser to exit gracefully after
/// `WM_CLOSE` before force-killing it. Chrome normally exits within a second.
#[cfg(windows)]
const STOP_GRACE: Duration = Duration::from_secs(3);

const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether the browser's everyday instance is open — the one with no
/// `--user-data-dir`, so instances started for other profiles never count.
pub fn default_running(kind: BrowserKind) -> bool {
    #[cfg(unix)]
    {
        command_lines().iter().any(|line| is_default_main(line, kind))
    }
    #[cfg(windows)]
    {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        crate::windows::is_singleton_running(&default_user_data_dir(kind, &local))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = kind;
        false
    }
}

/// Ids of profiles whose own browser instance is running. Instances started
/// before this app process (or by an earlier session) are found through the
/// profile's user-data-dir: Unix matches it in process command lines, Windows
/// probes Chromium's singleton message window / lockfile.
pub fn running_profiles(profiles: &[BrowserProfile], data_dir: &Path, tmp: &Path) -> HashSet<String> {
    if profiles.is_empty() {
        return HashSet::new();
    }
    #[cfg(unix)]
    {
        matching_profiles(&command_lines(), profiles, data_dir, tmp)
    }
    #[cfg(windows)]
    {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        profiles
            .iter()
            .filter(|profile| {
                let udd = user_data_dir(profile, data_dir, tmp)
                    .unwrap_or_else(|| default_user_data_dir(profile.browser, &local));
                crate::windows::is_singleton_running(&udd)
            })
            .map(|profile| profile.id.clone())
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (profiles, data_dir, tmp);
        HashSet::new()
    }
}

#[cfg(any(unix, test))]
fn command_has_exact_arg(command: &str, arg: &str) -> bool {
    let mut rest = command;
    while let Some(pos) = rest.find(arg) {
        let before_ok = pos == 0 || rest[..pos].ends_with(char::is_whitespace);
        let after = &rest[pos + arg.len()..];
        let after_ok = after.is_empty() || after.starts_with(char::is_whitespace);
        if before_ok && after_ok {
            return true;
        }
        rest = &rest[pos + arg.len()..];
    }
    false
}

#[cfg(any(unix, test))]
fn matching_profiles(
    lines: &[String],
    profiles: &[BrowserProfile],
    data_dir: &Path,
    tmp: &Path,
) -> HashSet<String> {
    profiles
        .iter()
        .filter(|profile| match user_data_arg(profile, data_dir, tmp) {
            Some(arg) => lines.iter().any(|line| command_has_exact_arg(line, &arg)),
            // A `Default` profile has no directory of its own: it is the
            // everyday instance, the one started without the flag. Instances
            // this app starts for other profiles always pass one, so they can
            // never make it look open.
            None => {
                profile.mode == ProfileMode::Default
                    && lines.iter().any(|line| is_default_main(line, profile.browser))
            }
        })
        .map(|profile| profile.id.clone())
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn is_linux_default_main(line: &str, kind: BrowserKind) -> bool {
    if line.contains("--user-data-dir") || line.contains("--type=") {
        return false;
    }
    let Some(argv0) = line.split_whitespace().next() else {
        return false;
    };
    let bin = argv0.rsplit('/').next().unwrap_or(argv0);
    match kind {
        BrowserKind::Chrome => matches!(
            bin,
            "chrome" | "google-chrome" | "google-chrome-stable" | "chromium" | "chromium-browser"
        ),
        BrowserKind::Edge => matches!(
            bin,
            "msedge" | "microsoft-edge" | "microsoft-edge-stable" | "microsoft-edge-beta"
        ),
    }
}

/// Whether a command line is the browser's everyday process: the executable
/// itself, without a `--user-data-dir` and without the `--type=` helper marker.
#[cfg(any(unix, test))]
fn is_default_main(line: &str, kind: BrowserKind) -> bool {
    if line.contains("--user-data-dir") || line.contains("--type=") {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        line.contains(&format!("{}.app/Contents/MacOS/", kind.bundle()))
    }
    #[cfg(target_os = "linux")]
    {
        is_linux_default_main(line, kind)
    }
    #[cfg(windows)]
    {
        line.to_lowercase().contains(&format!("\\{}", kind.exe_name()))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = kind;
        false
    }
}

/// Command lines of all processes, used by the Unix detection path.
#[cfg(unix)]
fn command_lines() -> Vec<String> {
    Command::new("ps")
        .args(["-axww", "-o", "command="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Stop the profile's browser: its own instance, or for `Default` the everyday
/// one, which has no `--user-data-dir` to match.
/// `launched_pid` is the process this app started; on Windows the singleton
/// window/lockfile resolves live browser instances first, falling back to `launched_pid`.
pub fn stop(
    profile: &BrowserProfile,
    data_dir: &Path,
    tmp: &Path,
    launched_pid: Option<u32>,
) -> bool {
    #[cfg(unix)]
    {
        let _ = launched_pid;
        let arg = user_data_arg(profile, data_dir, tmp);
        let Ok(output) = Command::new("ps")
            .args(["-axww", "-o", "pid=,command="])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return false;
        };
        let listing = String::from_utf8_lossy(&output.stdout);
        let pids = match &arg {
            Some(arg) => main_process_pids(&listing, arg),
            None => default_main_pids(&listing, profile.browser),
        };
        pids.iter().any(|pid| {
            Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
    }
    #[cfg(windows)]
    {
        let _ = (&user_data_arg,);
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let udd = user_data_dir(profile, data_dir, tmp)
            .unwrap_or_else(|| default_user_data_dir(profile.browser, &local));
        let pid = crate::windows::singleton_pid(&udd).or(launched_pid);
        let Some(pid) = pid else {
            return false;
        };
        // Close the browser's windows first so it shuts down gracefully and
        // flushes Preferences, which the exit read-back reads. taskkill /T
        // cannot do this: it refuses to terminate the parent while Chrome's
        // windowless children (GPU/utility/renderer) still run, so it never
        // even posts WM_CLOSE to the main window. /F mops up whatever lingers
        // past the grace period.
        if crate::windows::close_browser_windows(pid) > 0
            && crate::windows::wait_for_exit(pid, STOP_GRACE)
        {
            return true;
        }
        crate::windows::hidden_command("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (profile, data_dir, tmp, launched_pid, &user_data_arg);
        false
    }
}

/// The browser process (no `--type=`) whose command line holds `arg`. Falls
/// back to every match if the main process is not listed.
#[cfg(any(unix, test))]
fn main_process_pids(ps_output: &str, arg: &str) -> Vec<u32> {
    main_pids(ps_output, |command| command_has_exact_arg(command, arg))
}

/// The everyday browser's processes, matched by name instead of a directory.
#[cfg(unix)]
fn default_main_pids(ps_output: &str, kind: BrowserKind) -> Vec<u32> {
    main_pids(ps_output, |command| is_default_main(command, kind))
}

#[cfg(any(unix, test))]
fn main_pids(ps_output: &str, wanted: impl Fn(&str) -> bool) -> Vec<u32> {
    let matches: Vec<(u32, bool)> = ps_output
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim_start().split_once(char::is_whitespace)?;
            if !wanted(command) {
                return None;
            }
            Some((pid.parse().ok()?, command.contains("--type=")))
        })
        .collect();
    let main: Vec<u32> = matches
        .iter()
        .filter(|(_, helper)| !helper)
        .map(|(pid, _)| *pid)
        .collect();
    if main.is_empty() {
        matches.into_iter().map(|(pid, _)| pid).collect()
    } else {
        main
    }
}

/// Spawn the profile's browser. With a mark color on macOS the child also
/// gets a CDP debugging pipe (fds 3/4) so the Dock tile can be set; the
/// returned channel is `None` everywhere else.
pub fn spawn(
    profile: &BrowserProfile,
    maps: &[(String, String)],
    data_dir: &Path,
    tmp: &Path,
    mark: Option<[u8; 3]>,
) -> std::io::Result<(Child, Option<crate::dock::Pipe>)> {
    let exe = profile
        .executable()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "browser not found"))?;
    let mut cmd = Command::new(exe);
    cmd.args(launch_args(profile, maps, data_dir, tmp, mark))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    if profile.browser == BrowserKind::Edge {
        // Edge relaunches itself if Windows compatibility layers are set or
        // without skipping compat relaunch, dropping our Child handle immediately.
        cmd.env_remove("__COMPAT_LAYER");
        cmd.arg("--edge-skip-compat-layer-relaunch");
    }
    let pipe = (mark.is_some() || has_tile_mark(profile))
        .then(|| crate::dock::prepare(&mut cmd))
        .flatten();
    let child = cmd.spawn()?;
    #[cfg(target_os = "macos")]
    let pipe = {
        let mut pipe = pipe;
        if let Some(pipe) = &mut pipe {
            pipe.close_child_ends();
        }
        pipe
    };
    Ok((child, pipe))
}

fn is_stale_name(name: &str) -> bool {
    name.starts_with("shl-ephemeral-")
}

fn is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified).is_ok_and(|age| age > STALE_AFTER)
}

/// Remove leftover ephemeral dirs. A running browser keeps writing to its
/// dir, so only dirs untouched for a day are considered leftovers.
pub fn clean_stale(tmp: &Path) {
    let Ok(entries) = fs::read_dir(tmp) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_stale_name(&name) || !entry.path().is_dir() {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| is_stale(modified, now));
        if stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_profiles_match_the_user_data_dir() {
        let mut independent = BrowserProfile::new("a");
        independent.id = "a1".into();
        let mut ephemeral = BrowserProfile::new("b");
        ephemeral.id = "b1".into();
        ephemeral.mode = ProfileMode::Ephemeral;
        let mut everyday = BrowserProfile::new("c");
        everyday.id = "c1".into();
        everyday.mode = ProfileMode::Default;
        let profiles = [independent, ephemeral, everyday];
        let data = Path::new("/data");
        let tmp = Path::new("/tmp");
        let arg_a = user_data_arg(&profiles[0], data, tmp).unwrap();
        let arg_b = user_data_arg(&profiles[1], data, tmp).unwrap();
        let lines = vec![format!("browser {arg_a} --test-type")];
        assert_eq!(
            matching_profiles(&lines, &profiles, data, tmp),
            HashSet::from(["a1".to_string()])
        );
        let lines = vec![
            format!("browser --incognito {arg_b}"),
            format!(
                "\"browser\" {}",
                arg_a.replacen("--user-data-dir=", "--user-data-dir=\"", 1) + "\""
            ),
        ];
        // The quoted form is the copyable command, not a running process.
        assert_eq!(
            matching_profiles(&lines, &profiles, data, tmp),
            HashSet::from(["b1".to_string()])
        );
        assert!(matching_profiles(&lines, &profiles[2..], data, tmp).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_everyday_instance_is_matched_without_a_profile_directory() {
        let mut everyday = BrowserProfile::new("c");
        everyday.id = "c1".into();
        everyday.mode = ProfileMode::Default;
        let profiles = [everyday];
        let (data, tmp) = (Path::new("/data"), Path::new("/tmp"));

        // Another profile's instance always passes its own directory, so it
        // must never make the default profile look open.
        let other = vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome \
             --user-data-dir=/data/browser-profiles/a1"
                .to_string(),
        ];
        assert!(matching_profiles(&other, &profiles, data, tmp).is_empty());

        // Nor do the everyday instance's helpers.
        let helpers = vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --type=renderer"
                .to_string(),
        ];
        assert!(matching_profiles(&helpers, &profiles, data, tmp).is_empty());

        let everyday_line = vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --restore-last-session"
                .to_string(),
        ];
        assert_eq!(
            matching_profiles(&everyday_line, &profiles, data, tmp),
            HashSet::from(["c1".to_string()])
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stopping_the_default_targets_the_everyday_process() {
        let ps = "  200 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n\
                  201 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --type=renderer\n\
                  202 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome \
                      --user-data-dir=/data/browser-profiles/a1\n\
                  203 /Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge\n";
        assert_eq!(default_main_pids(ps, BrowserKind::Chrome), [200]);
        assert_eq!(default_main_pids(ps, BrowserKind::Edge), [203]);
    }

    #[test]
    fn stop_targets_the_browser_process_not_helpers() {
        let ps = "  100 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome \
                  --user-data-dir=/data/browser-profiles/a1\n\
                  101 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome \
                  --type=renderer --user-data-dir=/data/browser-profiles/a1\n\
                  102 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome \
                  --user-data-dir=/data/browser-profiles/other\n";
        assert_eq!(main_process_pids(ps, "--user-data-dir=/data/browser-profiles/a1"), [100]);
        let helpers = "  101 chrome --type=renderer --user-data-dir=/data/p\n";
        assert_eq!(main_process_pids(helpers, "--user-data-dir=/data/p"), [101]);
        assert!(main_process_pids(ps, "--user-data-dir=/nope").is_empty());
    }

    #[test]
    fn running_profiles_empty_slice_returns_empty() {
        assert!(running_profiles(&[], Path::new("/data"), Path::new("/tmp")).is_empty());
    }

    #[test]
    fn linux_default_browser_matching_ignores_helpers_and_profiles() {
        assert!(is_linux_default_main("/opt/google/chrome/chrome --restore-last-session", BrowserKind::Chrome));
        assert!(is_linux_default_main("/usr/bin/chromium", BrowserKind::Chrome));
        assert!(!is_linux_default_main("/opt/google/chrome/chrome --type=renderer", BrowserKind::Chrome));
        assert!(!is_linux_default_main(
            "/opt/google/chrome/chrome --user-data-dir=/data/p1",
            BrowserKind::Chrome
        ));
        assert!(is_linux_default_main("/opt/microsoft/msedge/msedge", BrowserKind::Edge));
        assert!(!is_linux_default_main("/opt/microsoft/msedge/msedge", BrowserKind::Chrome));
    }

    #[test]
    fn stale_scan_only_touches_our_old_dirs() {
        assert!(is_stale_name("shl-ephemeral-p1"));
        assert!(!is_stale_name("shl-update-p1"));
        let now = SystemTime::now();
        assert!(is_stale(now - STALE_AFTER - Duration::from_secs(1), now));
        assert!(!is_stale(now - Duration::from_secs(60), now));
    }
}
