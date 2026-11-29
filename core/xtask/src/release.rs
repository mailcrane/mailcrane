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
        format!("bad release tag `{tag}`: {why} (expected vMAJOR.MINOR.PATCH[-alpha.N|-beta.N|-rc.N], e.g. v0.1.0 or v0.1.0-rc.1)")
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
        "release-check needs a tag, e.g. `cargo xtask release-check v0.1.0`".to_string()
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

/// The release a nightly build leads up to (#1018, #1072): the alpha after
/// `last` (the newest `v*` tag), or `1.0.0-alpha.1` before any tag. After
/// `alpha.N` it's `alpha.N+1`; after a beta or release candidate, the next of
/// those; after a release, the next patch's first alpha.
pub fn next_prerelease(last: Option<&str>) -> Result<String, Error> {
    let Some(last) = last else {
        return Ok("1.0.0-alpha.1".to_owned());
    };
    parse_tag(last)?;
    let name = last.trim_start_matches('v');
    let (core, pre) = match name.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (name, None),
    };
    match pre.and_then(|p| p.split_once('.')) {
        Some((stage, n)) => {
            let n: u32 = n
                .parse()
                .map_err(|_| format!("bad pre-release in {last}"))?;
            Ok(format!("{core}-{stage}.{}", n.saturating_add(1)))
        }
        None => {
            let mut parts = core.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
            let (major, minor, patch) = (
                parts.next().unwrap_or(0),
                parts.next().unwrap_or(0),
                parts.next().unwrap_or(0),
            );
            Ok(format!(
                "{major}.{minor}.{}-alpha.1",
                patch.saturating_add(1)
            ))
        }
    }
}

/// A nightly build's `versionName` and `versionCode` (#1072):
/// `<next pre-release>-nightly.<date>`, and one below that release's code, so
/// the release itself always installs over the nightlies before it.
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
    let out: Vec<String> = gradle
        .lines()
        .map(|line| {
            let indent = &line[..line.len() - line.trim_start().len()];
            let t = line.trim_start();
            if t.starts_with("versionCode")
                && t["versionCode".len()..].trim_start().starts_with('=')
            {
                format!("{indent}versionCode = {code}")
            } else if t.starts_with("versionName")
                && t["versionName".len()..].trim_start().starts_with('=')
            {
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
            "--date" => date = args.next(),
            "--apply" => apply = true,
            other => return Err(format!("nightly-version: unexpected `{other}`")),
        }
    }
    let date = match date {
        Some(d) => d,
        None => {
            let out = std::process::Command::new("date")
                .args(["-u", "+%Y%m%d"])
                .output()
                .map_err(|e| format!("date: {e}"))?;
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }
    };
    let tags = std::process::Command::new("git")
        .args(["tag", "--list", "v*"])
        .current_dir(&ctx.root)
        .output()
        .map_err(|e| format!("git tag: {e}"))?;
    let tags = String::from_utf8_lossy(&tags.stdout).into_owned();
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
    fn a_nightly_version_is_written_into_the_gradle_file() {
        let g = gradle("1", "\"0.0.0\"");
        let out = with_version(&g, "1.0.0-alpha.1-nightly.20261129", 1_000_000).expect("written");
        assert_eq!(
            read_gradle(&out),
            Ok((1_000_000, "1.0.0-alpha.1-nightly.20261129".to_owned()))
        );
        assert!(with_version("no versions here", "x", 1).is_err());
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
        assert!(check("v0.1.0", &gradle("10099", "\"0.1.0\"")).is_ok());
        assert!(check("v0.1.0-rc.1", &gradle("10071", "\"0.1.0-rc.1\"")).is_ok());
    }

    #[test]
    fn mismatches_are_reported_together() {
        let err = check("v0.2.0", &gradle("1", "\"0.0.0\"")).unwrap_err();
        assert!(err.contains("versionName"), "{err}");
        assert!(err.contains("versionCode"), "{err}");
        assert!(check("v0.1.0", &gradle("10099", "\"0.1.0-rc.1\"")).is_err());
        assert!(
            check("v0.1.0", &gradle("100", "\"0.1.0\"")).is_err(),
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
}
