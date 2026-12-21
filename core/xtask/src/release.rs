//! `cargo xtask release-check <tag>`: the release tag and the Android version
//! in `android/app/build.gradle.kts` must agree (M6-03, #70).
//!
//! Tags are `vMAJOR.MINOR.PATCH`, optionally with a pre-release suffix
//! `alpha.N`, `beta.N` or `rc.N` (`v1.0.0-alpha.2`). `versionName` is the tag
//! without the `v`, and
//! `versionCode = MAJOR * 1_000_000 + MINOR * 10_000 + PATCH * 100 + STAGE`,
//! where STAGE is N for `alpha.N` (1–39), 40 + N for `beta.N` (1–29), 70 + N
//! for `rc.N` (1–28) and 99 for the release itself. Every tag then has its own
//! code, in release order, so a phone accepts each update: alpha.1 and alpha.2
//! no longer share one, and the final release replaces its candidates.
//! docs/releasing.md explains the scheme.

use std::fs;

use crate::{say, Ctx, Error};

/// A parsed release tag.
#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    /// The tag without its leading `v`: what `versionName` must be.
    pub name: String,
    /// What `versionCode` must be.
    pub code: u32,
}

/// Google Play's limit for `versionCode`.
const MAX_VERSION_CODE: u32 = 2_100_000_000;

/// The STAGE part of `versionCode` for a pre-release suffix, or `None` if it
/// isn't `alpha.N`, `beta.N` or `rc.N` with N in range. The ranges keep every
/// stage below the next one's first code and the release's 99.
fn stage_of(pre: &str) -> Option<u32> {
    let (name, n) = pre.split_once('.')?;
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) || n.starts_with('0') {
        return None;
    }
    let n: u32 = n.parse().ok()?;
    let (base, max) = match name {
        "alpha" => (0, 39),
        "beta" => (40, 29),
        "rc" => (70, 28),
        _ => return None,
    };
    (1..=max).contains(&n).then_some(base + n)
}

/// Parses `vMAJOR.MINOR.PATCH[-alpha.N|-beta.N|-rc.N]`.
pub fn parse_tag(tag: &str) -> Result<Version, Error> {
    let bad = |why: &str| {
        format!("bad release tag `{tag}`: {why} (expected vMAJOR.MINOR.PATCH[-alpha.N|-beta.N|-rc.N], e.g. v1.0.0 or v1.0.0-rc.1)")
    };
    let name = tag.strip_prefix('v').ok_or_else(|| bad("no leading `v`"))?;
    let (core, pre) = match name.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (name, None),
    };
    let stage = match pre {
        None => 99,
        Some(pre) => stage_of(pre).ok_or_else(|| {
            bad("the pre-release part must be alpha.N (N 1–39), beta.N (1–29) or rc.N (1–28)")
        })?,
    };
    let parts: Vec<&str> = core.split('.').collect();
    let [major, minor, patch] = parts.as_slice() else {
        return Err(bad("needs three numbers"));
    };
    let number = |s: &str| -> Result<u32, Error> {
        if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()) {
            return Err(bad("each part must be a number"));
        }
        // Leading zeros would make two tags map to one version.
        if s.len() > 1 && s.starts_with('0') {
            return Err(bad("no leading zeros"));
        }
        s.parse::<u32>().map_err(|_| bad("number too large"))
    };
    let (major, minor, patch) = (number(major)?, number(minor)?, number(patch)?);
    if minor > 99 || patch > 99 {
        return Err(bad("MINOR and PATCH must be below 100 for versionCode"));
    }
    if (major, minor, patch) == (0, 0, 0) {
        return Err(bad("v0.0.0 isn't a release"));
    }
    let code = major
        .checked_mul(1_000_000)
        .and_then(|c| c.checked_add(minor * 10_000))
        .and_then(|c| c.checked_add(patch * 100))
        .and_then(|c| c.checked_add(stage))
        // Google Play's limit for versionCode.
        .filter(|c| *c <= MAX_VERSION_CODE)
        .ok_or_else(|| bad("MAJOR is too large for versionCode"))?;
    Ok(Version {
        name: name.to_string(),
        code,
    })
}

/// The `versionCode` and `versionName` set in the Gradle file. Each must
/// appear exactly once, so a second, overriding line can't slip past.
pub fn read_gradle(text: &str) -> Result<(u32, String), Error> {
    let lines = |key: &str| -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter_map(|l| l.strip_prefix(key))
            .map(str::trim_start)
            .filter_map(|l| l.strip_prefix('='))
            .map(|v| v.trim().to_string())
            .collect()
    };
    let one = |key: &str| -> Result<String, Error> {
        match lines(key).as_slice() {
            [v] => Ok(v.clone()),
            [] => Err(format!(
                "`{key} = …` not found in android/app/build.gradle.kts"
            )),
            _ => Err(format!(
                "`{key}` is set more than once in android/app/build.gradle.kts"
            )),
        }
    };
    let code = one("versionCode")?;
    let code = code
        .parse::<u32>()
        .map_err(|_| format!("versionCode `{code}` is not a plain number"))?;
    let name = one("versionName")?;
    let name = name
        .strip_prefix('"')
        .and_then(|n| n.strip_suffix('"'))
        .filter(|n| !n.contains('"') && !n.contains('$'))
        .ok_or_else(|| format!("versionName `{name}` is not a plain string"))?
        .to_string();
    Ok((code, name))
}

/// Compares the tag with the Gradle file's text.
pub fn check(tag: &str, gradle: &str) -> Result<Version, Error> {
    let want = parse_tag(tag)?;
    let first = parse_tag(&format!("v{FIRST_RELEASE}"))?.code;
    if want.code < first {
        return Err(format!(
            "tag {tag} is below v{FIRST_RELEASE}: releases start there, because nightly builds already \
             use versionCodes from {} and the codes must keep rising (#1072)",
            first.saturating_sub(1)
        ));
    }
    let (code, name) = read_gradle(gradle)?;
    let mut problems = Vec::new();
    if name != want.name {
        problems.push(format!(
            "versionName is \"{name}\" but tag {tag} needs \"{}\"",
            want.name
        ));
    }
    if code != want.code {
        problems.push(format!(
            "versionCode is {code} but tag {tag} needs {}",
            want.code
        ));
    }
    if problems.is_empty() {
        Ok(want)
    } else {
        Err(format!(
            "{}\nBump both in android/app/build.gradle.kts in a PR, merge it, then tag that commit (docs/releasing.md).",
            problems.join("\n")
        ))
    }
}

/// The command: `cargo xtask release-check <tag>`.
pub fn run(ctx: &Ctx, mut args: impl Iterator<Item = String>) -> Result<(), Error> {
    let tag = args.next().ok_or_else(|| {
        "release-check needs a tag, e.g. `cargo xtask release-check v1.0.0-alpha.1`".to_string()
    })?;
    if let Some(extra) = args.next() {
        return Err(format!("release-check takes one tag; unexpected `{extra}`"));
    }
    let path = ctx.root.join("android/app/build.gradle.kts");
    let gradle =
        fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let v = check(&tag, &gradle)?;
    say(format_args!(
        "release-check: {tag} matches versionName \"{}\" and versionCode {}",
        v.name, v.code
    ));
    Ok(())
}

/// The first release tag (without its `v`). Nightlies before any tag lead up
/// to it, and release-check refuses anything below it, so versionCodes only
/// ever rise (#1072).
pub const FIRST_RELEASE: &str = "1.0.0-alpha.1";

/// The release a nightly build leads up to (#1018, #1072): the one after
/// `last` (the newest `v*` tag), or [`FIRST_RELEASE`] before any tag. After
/// `alpha.N` it's `alpha.N+1`, and likewise for beta and rc. Past a stage's
/// last number (alpha.39, beta.29, rc.28) it's the next stage's first, and
/// after rc.28 the release itself. After a release it's the next patch's
/// first alpha, or the next MINOR's (MAJOR's) when PATCH (and MINOR) is 99.
pub fn next_prerelease(last: Option<&str>) -> Result<String, Error> {
    let Some(last) = last else {
        return Ok(FIRST_RELEASE.to_owned());
    };
    parse_tag(last)?;
    let name = last.strip_prefix('v').unwrap_or(last);
    let (core, pre) = match name.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (name, None),
    };
    let next = match pre.and_then(|p| p.split_once('.')) {
        Some((stage, n)) => {
            let n: u32 = n
                .parse()
                .map_err(|_| format!("bad pre-release in {last}"))?;
            let same_stage = format!("{core}-{stage}.{}", n.saturating_add(1));
            if parse_tag(&format!("v{same_stage}")).is_ok() {
                same_stage
            } else {
                match stage {
                    "alpha" => format!("{core}-beta.1"),
                    "beta" => format!("{core}-rc.1"),
                    _ => core.to_owned(),
                }
            }
        }
        None => {
            let parts: Vec<u32> = core
                .split('.')
                .map(|p| {
                    p.parse::<u32>()
                        .map_err(|_| format!("bad version in {last}"))
                })
                .collect::<Result<_, _>>()?;
            let [major, minor, patch] = parts.as_slice() else {
                return Err(format!("bad version in {last}"));
            };
            let core = if *patch < 99 {
                format!("{major}.{minor}.{}", patch + 1)
            } else if *minor < 99 {
                format!("{major}.{}.0", minor + 1)
            } else {
                format!("{}.0.0", major.saturating_add(1))
            };
            format!("{core}-alpha.1")
        }
    };
    // Past every limit (MAJOR 2099) there's no next release to name.
    parse_tag(&format!("v{next}"))?;
    Ok(next)
}

/// A nightly build's `versionName` and `versionCode` (#1072):
/// `<next pre-release>-nightly.<date>`, and one below that release's code, so
/// codes follow release order. Right after `alpha.N` is tagged, the nightly's
/// code equals alpha.N's. Nightlies are signed with the development key, so
/// neither installs over the other; the codes only keep the nightlies in order.
pub fn nightly_version(last: Option<&str>, date: &str) -> Result<(String, u32), Error> {
    if date.len() != 8 || !date.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("the date must be YYYYMMDD, not `{date}`"));
    }
    let next = next_prerelease(last)?;
    let code = parse_tag(&format!("v{next}"))?.code.saturating_sub(1);
    Ok((format!("{next}-nightly.{date}"), code))
}

/// The newest of `tags` (by versionCode), ignoring anything that isn't a
/// release tag.
pub fn newest_tag<'a>(tags: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    tags.into_iter()
        .filter_map(|t| parse_tag(t).ok().map(|v| (v.code, t)))
        .max_by_key(|(code, _)| *code)
        .map(|(_, t)| t)
}

/// `gradle` with its `versionName` and `versionCode` lines set, for a nightly
/// build's working copy (never committed).
pub fn with_version(gradle: &str, name: &str, code: u32) -> Result<String, Error> {
    read_gradle(gradle)?;
    let sets = |t: &str, key: &str| {
        t.strip_prefix(key)
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    };
    let out: Vec<String> = gradle
        .lines()
        .map(|line| {
            let t = line.trim_start();
            let indent = line.strip_suffix(t).unwrap_or_default();
            if sets(t, "versionCode") {
                format!("{indent}versionCode = {code}")
            } else if sets(t, "versionName") {
                format!("{indent}versionName = \"{name}\"")
            } else {
                line.to_owned()
            }
        })
        .collect();
    let mut text = out.join("\n");
    if gradle.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

/// `cargo xtask nightly-version [--date YYYYMMDD] [--apply]` (#1072): prints
/// the nightly's versionName and versionCode from the newest `v*` tag, and
/// with `--apply` writes them into android/app/build.gradle.kts (CI's working
/// copy only).
pub fn run_nightly(ctx: &Ctx, args: impl Iterator<Item = String>) -> Result<(), Error> {
    let mut date = None;
    let mut apply = false;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--date" => {
                let d = args
                    .next()
                    .ok_or_else(|| "nightly-version: --date needs YYYYMMDD".to_owned())?;
                date = Some(d);
            }
            "--apply" => apply = true,
            other => return Err(format!("nightly-version: unexpected `{other}`")),
        }
    }
    let date = match date {
        Some(d) => d,
        None => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| format!("the clock is before 1970: {e}"))?
                .as_secs();
            utc_date(secs)
        }
    };
    // A failing `git tag` must not look like "no tag yet".
    let tags = command_output(
        std::process::Command::new("git")
            .args(["tag", "--list", "v*"])
            .current_dir(&ctx.root),
    )?;
    let last = newest_tag(tags.lines().map(str::trim));
    let (name, code) = nightly_version(last, &date)?;
    say(format_args!(
        "nightly-version: versionName \"{name}\", versionCode {code}"
    ));
    if apply {
        let path = ctx.root.join("android/app/build.gradle.kts");
        let gradle =
            fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
        fs::write(&path, with_version(&gradle, &name, code)?)
            .map_err(|e| format!("writing {}: {e}", path.display()))?;
    }
    Ok(())
}

/// The UTC date of `secs` after the Unix epoch, as YYYYMMDD, without an
/// outside `date` (absent on Windows). Howard Hinnant's days-to-civil
/// algorithm.
fn utc_date(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX / 2) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}")
}

/// A command's stdout, or an error with its stderr when it can't start or fails.
fn command_output(cmd: &mut std::process::Command) -> Result<String, Error> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().map_err(|e| format!("{name}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{name} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1072: nightlies name the release they lead up to, and their code stays below it.
    #[test]
    fn nightlies_lead_up_to_the_next_prerelease() {
        assert_eq!(next_prerelease(None).as_deref(), Ok("1.0.0-alpha.1"));
        assert_eq!(
            next_prerelease(Some("v1.0.0-alpha.1")).as_deref(),
            Ok("1.0.0-alpha.2")
        );
        assert_eq!(
            next_prerelease(Some("v1.0.0-beta.3")).as_deref(),
            Ok("1.0.0-beta.4")
        );
        assert_eq!(
            next_prerelease(Some("v1.0.0")).as_deref(),
            Ok("1.0.1-alpha.1")
        );
        assert!(next_prerelease(Some("v1.0")).is_err());
        // #1097 review: past a stage's last number, the next stage or the
        // release; past PATCH (MINOR) 99, the next MINOR (MAJOR).
        for (last, next) in [
            ("v1.0.0-alpha.38", "1.0.0-alpha.39"),
            ("v1.0.0-alpha.39", "1.0.0-beta.1"),
            ("v1.0.0-beta.29", "1.0.0-rc.1"),
            ("v1.0.0-rc.28", "1.0.0"),
            ("v1.0.98", "1.0.99-alpha.1"),
            ("v1.0.99", "1.1.0-alpha.1"),
            ("v1.99.99", "2.0.0-alpha.1"),
        ] {
            assert_eq!(next_prerelease(Some(last)).as_deref(), Ok(next), "{last}");
            let (_, code) = nightly_version(Some(last), "20261129").expect("version");
            let shipped = parse_tag(last).expect("tag").code;
            assert!(
                code >= shipped,
                "{last}: a nightly's code never drops below it"
            );
        }
        assert!(next_prerelease(Some("v2099.99.99")).is_err());
        let (name, code) = nightly_version(Some("v1.0.0-alpha.1"), "20261129").expect("version");
        assert_eq!(name, "1.0.0-alpha.2-nightly.20261129");
        let alpha2 = parse_tag("v1.0.0-alpha.2").expect("tag").code;
        assert_eq!(code, alpha2 - 1, "one below the alpha it leads to");
        let (name, code) = nightly_version(None, "20261129").expect("version");
        assert_eq!(name, "1.0.0-alpha.1-nightly.20261129");
        assert!(code < parse_tag("v1.0.0-alpha.1").expect("tag").code);
        assert!(nightly_version(None, "2026-11-29").is_err());
        assert_eq!(
            newest_tag([
                "v1.0.0-alpha.1",
                "v1.0.0-alpha.10",
                "v1.0.0-alpha.2",
                "test-build-1",
                "vbad"
            ]),
            Some("v1.0.0-alpha.10")
        );
        assert_eq!(newest_tag(Vec::<&str>::new()), None);
    }

    #[test]
    fn utc_dates_are_worked_out_without_an_outside_date() {
        assert_eq!(utc_date(0), "19700101");
        assert_eq!(utc_date(951_782_400), "20000229");
        assert_eq!(utc_date(1_798_761_599), "20261231");
        assert_eq!(utc_date(1_798_761_600), "20270101");
        assert_eq!(utc_date(1_796_083_200), "20261201");
    }

    #[test]
    fn a_nightly_version_is_written_into_the_gradle_file() {
        let g = gradle("1", "\"0.0.0\"");
        let out = with_version(&g, "1.0.0-alpha.1-nightly.20261129", 1_000_000).expect("written");
        assert_eq!(
            read_gradle(&out),
            Ok((1_000_000, "1.0.0-alpha.1-nightly.20261129".to_owned()))
        );
        assert!(with_version("no versions here", "x", 1).is_err());
        // Other lines, the indentation and a missing final newline are kept.
        let g = "android {\n\tversionCode = 5\n  versionName = \"x\"\n  versionCodeSuffix = 1\n}";
        assert_eq!(
            with_version(g, "y", 6).as_deref(),
            Ok("android {\n\tversionCode = 6\n  versionName = \"y\"\n  versionCodeSuffix = 1\n}")
        );
    }

    fn gradle(code: &str, name: &str) -> String {
        format!("    defaultConfig {{\n        versionCode = {code}\n        versionName = {name}\n    }}\n")
    }

    #[test]
    fn parses_plain_and_pre_release_tags() {
        assert_eq!(
            parse_tag("v0.1.0"),
            Ok(Version {
                name: "0.1.0".into(),
                code: 10_099
            })
        );
        assert_eq!(
            parse_tag("v1.2.3-rc.1"),
            Ok(Version {
                name: "1.2.3-rc.1".into(),
                code: 1_020_371
            })
        );
        assert_eq!(parse_tag("v1.0.0-alpha.1").map(|v| v.code), Ok(1_000_001));
        assert_eq!(parse_tag("v1.0.0-beta.2").map(|v| v.code), Ok(1_000_042));
        assert_eq!(parse_tag("v0.0.1").map(|v| v.code), Ok(199));
        assert_eq!(parse_tag("v12.99.99").map(|v| v.code), Ok(12_999_999));
        // Google Play's limit: the highest MAJOR that fits is 2099.
        assert_eq!(parse_tag("v2099.99.99").map(|v| v.code), Ok(2_099_999_999));
        assert!(parse_tag("v2100.0.0").is_err());
    }

    /// Every release a phone could install gets a higher code than the one
    /// before it: pre-releases in order, the release after its candidates, and
    /// the next patch's first alpha after that release.
    #[test]
    fn version_codes_follow_release_order() {
        let order = [
            "v0.9.9",
            "v1.0.0-alpha.1",
            "v1.0.0-alpha.2",
            "v1.0.0-alpha.39",
            "v1.0.0-beta.1",
            "v1.0.0-beta.29",
            "v1.0.0-rc.1",
            "v1.0.0-rc.28",
            "v1.0.0",
            "v1.0.1-alpha.1",
            "v1.0.1",
            "v1.1.0-rc.1",
            "v1.1.0",
            "v2.0.0-alpha.1",
        ];
        let codes: Vec<u32> = order
            .iter()
            .map(|t| parse_tag(t).unwrap_or_else(|e| panic!("{e}")).code)
            .collect();
        for (pair, tags) in codes.windows(2).zip(order.windows(2)) {
            assert!(
                pair[0] < pair[1],
                "{} ({}) must be below {} ({})",
                tags[0],
                pair[0],
                tags[1],
                pair[1]
            );
        }
    }

    #[test]
    fn refuses_malformed_tags() {
        for tag in [
            "",
            "v",
            "0.1.0",
            "v0.1",
            "v0.1.0.0",
            "v0.1.x",
            "v0.100.0",
            "v0.1.100",
            "v01.0.0",
            "v0.0.0",
            "v0.1.0-",
            "v0.1.0-rc 1",
            "v0.1.0-rc/1",
            // Only alpha.N, beta.N and rc.N, with N in range (release-check
            // refuses what versionCode can't order).
            "v0.1.0-rc",
            "v0.1.0-rc.0",
            "v0.1.0-rc.01",
            "v0.1.0-rc.29",
            "v0.1.0-beta.30",
            "v0.1.0-alpha.40",
            "v0.1.0-preview.1",
            "v0.1.0-RC.1",
            "v0.1.0-rc.1.2",
            "v2101.0.0",
            "v-1.0.0",
            "v+1.0.0",
            "v99999999.0.0",
            "v0..0",
        ] {
            assert!(parse_tag(tag).is_err(), "{tag} should be refused");
        }
    }

    #[test]
    fn matching_versions_pass() {
        assert!(check("v1.0.0", &gradle("1000099", "\"1.0.0\"")).is_ok());
        assert!(check("v1.0.0-rc.1", &gradle("1000071", "\"1.0.0-rc.1\"")).is_ok());
        assert!(check("v1.0.0-alpha.1", &gradle("1000001", "\"1.0.0-alpha.1\"")).is_ok());
    }

    /// #1097 review: nightlies before the first tag use code 1000000, so a
    /// first tag below 1.0.0-alpha.1 would lower the code.
    #[test]
    fn tags_below_the_first_release_are_refused() {
        let err = check("v0.1.0", &gradle("10099", "\"0.1.0\"")).unwrap_err();
        assert!(err.contains("below v1.0.0-alpha.1"), "{err}");
        assert!(check("v0.9.9", &gradle("90999", "\"0.9.9\"")).is_err());
    }

    #[test]
    fn mismatches_are_reported_together() {
        let err = check("v1.2.0", &gradle("1", "\"0.0.0\"")).unwrap_err();
        assert!(err.contains("versionName"), "{err}");
        assert!(err.contains("versionCode"), "{err}");
        assert!(check("v1.0.0", &gradle("1000099", "\"1.0.0-rc.1\"")).is_err());
        assert!(
            check("v1.0.0", &gradle("100", "\"1.0.0\"")).is_err(),
            "the old scheme's code"
        );
    }

    #[test]
    fn odd_gradle_files_are_refused() {
        // Missing, computed or duplicated values.
        assert!(read_gradle("versionName = \"0.1.0\"").is_err());
        assert!(read_gradle(&gradle("1 + 99", "\"0.1.0\"")).is_err());
        assert!(read_gradle(&gradle("100", "computeName()")).is_err());
        assert!(read_gradle(&gradle("100", "\"0.$minor.0\"")).is_err());
        let twice = gradle("100", "\"0.1.0\"") + "versionCode = 100\n";
        assert!(read_gradle(&twice).is_err());
    }

    #[test]
    fn reads_the_real_gradle_file() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../android/app/build.gradle.kts"
        );
        let text = std::fs::read_to_string(path).unwrap();
        assert!(read_gradle(&text).is_ok());
    }

    /// build.gradle.kts's mailcraneNightlyCryptoUi gate (#2644): turns the crypto
    /// screens on only for a nightly's versionName. Pinned here, with a matcher
    /// for the same pattern (xtask has no regex crate), so every name
    /// `nightly-version` can write passes it, and a tag's never does.
    const NIGHTLY_GATE: &str =
        r#"Regex("""\d+\.\d+\.\d+(-(alpha|beta|rc)\.\d+)?-nightly\.\d{8}""")"#;

    fn digits(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
    }

    /// `\d+\.\d+\.\d+(-(alpha|beta|rc)\.\d+)?-nightly\.\d{8}`, whole string.
    fn gate_matches(name: &str) -> bool {
        let Some((head, date)) = name.rsplit_once("-nightly.") else {
            return false;
        };
        if date.len() != 8 || !digits(date) {
            return false;
        }
        let (core, pre) = match head.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (head, None),
        };
        let core_ok = core.split('.').count() == 3 && core.split('.').all(digits);
        let pre_ok = pre.is_none_or(|pre| {
            pre.split_once('.')
                .is_some_and(|(stage, n)| matches!(stage, "alpha" | "beta" | "rc") && digits(n))
        });
        core_ok && pre_ok
    }

    #[test]
    fn gate_matches_every_nightly_name() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../android/app/build.gradle.kts"
        );
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            text.contains(NIGHTLY_GATE),
            "build.gradle.kts's nightly gate changed: update NIGHTLY_GATE and gate_matches with it"
        );
        let lasts = [
            None,
            Some("v1.0.0-alpha.1"),
            Some("v1.0.0-alpha.39"),
            Some("v1.0.0-beta.29"),
            Some("v1.0.0-rc.27"),
            Some("v1.0.0-rc.28"),
            Some("v1.0.0"),
            Some("v1.99.99"),
        ];
        for last in lasts {
            let (name, _) = nightly_version(last, "20261221").expect("version");
            assert!(gate_matches(&name), "{last:?}: {name}");
        }
        for not in [
            "0.0.0",
            "1.0.0",
            "1.0.0-alpha.3",
            "1.0.0-alpha.1-nightly.x",
            "1.0.0-alpha.1-nightly.2026122",
            "1.0.0-gamma.1-nightly.20261221",
            "1.0-nightly.20261221",
            "1.0.0-alpha.1-nightly.20261221 ",
        ] {
            assert!(!gate_matches(not), "{not}");
        }
    }
}
