use sha2::{Digest, Sha256};

use crate::error::CoreError;

/// GitHub REST API endpoint for the latest stable Kasumi release.
pub const GITHUB_LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/misty-swan/kasumi/releases/latest";

/// Required URL prefix for all release asset downloads.
pub const ALLOWED_DOWNLOAD_URL_PREFIX: &str = "https://github.com/misty-swan/kasumi/releases/";

/// Required URL prefix for release HTML pages.
pub const ALLOWED_HTML_URL_PREFIX: &str = "https://github.com/misty-swan/kasumi/";

/// Expected installer asset filename on GitHub Releases.
pub const INSTALLER_ASSET_NAME: &str = "kasumi-setup-x86_64.exe";
/// Expected portable ZIP asset filename on GitHub Releases.
pub const PORTABLE_ZIP_ASSET_NAME: &str = "kasumi-windows-x86_64.zip";
/// Expected SHA-256 checksum manifest filename on GitHub Releases.
pub const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

/// Metadata parsed from the GitHub latest release response.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub installer_url: Option<String>,
    pub portable_zip_url: Option<String>,
    pub checksums_url: Option<String>,
}

/// Parses a strict `major.minor.patch` semantic version (with an optional leading
/// `v` or `V`). Pre-release or build metadata suffixes (e.g. `-alpha`, `+build`)
/// return `None` so unstable releases are excluded from automatic updates.
pub fn parse_semver(version_or_tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version_or_tag.trim();
    let core = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if major_s.is_empty() || minor_s.is_empty() || patch_s.is_empty() {
        return None;
    }
    if !major_s.bytes().all(|b| b.is_ascii_digit())
        || !minor_s.bytes().all(|b| b.is_ascii_digit())
        || !patch_s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }

    Some((
        major_s.parse::<u64>().ok()?,
        minor_s.parse::<u64>().ok()?,
        patch_s.parse::<u64>().ok()?,
    ))
}

/// Returns `true` if both `current` and `candidate` are valid stable semantic
/// versions and `candidate > current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsonContainer {
    Object { expecting_key: bool },
    Array,
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\r' | b'\n') {
        *pos += 1;
    }
}

fn parse_hex4(bytes: &[u8], pos: &mut usize) -> Result<u16, CoreError> {
    if *pos + 4 > bytes.len() {
        return Err(CoreError::Other("incomplete \\uXXXX escape in JSON".into()));
    }
    let slice = std::str::from_utf8(&bytes[*pos..*pos + 4])
        .map_err(|_| CoreError::Other("invalid \\uXXXX escape in JSON".into()))?;
    let val = u16::from_str_radix(slice, 16)
        .map_err(|_| CoreError::Other("invalid hex digit in \\uXXXX escape".into()))?;
    *pos += 4;
    Ok(val)
}

fn read_json_string(json: &str, pos: &mut usize) -> Result<String, CoreError> {
    let bytes = json.as_bytes();
    if bytes.get(*pos) != Some(&b'"') {
        return Err(CoreError::Other("expected JSON string".into()));
    }
    *pos += 1;
    let mut out = String::new();
    let mut seg_start = *pos;

    while *pos < bytes.len() {
        match bytes[*pos] {
            b'"' => {
                out.push_str(&json[seg_start..*pos]);
                *pos += 1;
                return Ok(out);
            }
            b'\\' => {
                out.push_str(&json[seg_start..*pos]);
                *pos += 1;
                let esc = *bytes
                    .get(*pos)
                    .ok_or_else(|| CoreError::Other("unterminated JSON escape".into()))?;
                *pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = parse_hex4(bytes, pos)?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if bytes.get(*pos..*pos + 2) == Some(b"\\u") {
                                *pos += 2;
                                let low = parse_hex4(bytes, pos)?;
                                let combined = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                out.push(char::from_u32(combined).unwrap_or('\u{FFFD}'));
                            } else {
                                out.push('\u{FFFD}');
                            }
                        } else {
                            out.push(char::from_u32(code as u32).unwrap_or('\u{FFFD}'));
                        }
                    }
                    _ => return Err(CoreError::Other("invalid JSON escape sequence".into())),
                }
                seg_start = *pos;
            }
            _ => {
                *pos += 1;
            }
        }
    }

    Err(CoreError::Other("unterminated JSON string".into()))
}

fn read_json_primitive<'a>(json: &'a str, pos: &mut usize) -> Result<&'a str, CoreError> {
    let bytes = json.as_bytes();
    let start = *pos;
    while *pos < bytes.len()
        && !matches!(
            bytes[*pos],
            b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']' | b'"' | b':' | b'{' | b'['
        )
    {
        *pos += 1;
    }
    if *pos == start {
        return Err(CoreError::Other("unexpected token in JSON".into()));
    }
    Ok(&json[start..*pos])
}

fn validate_safe_url(url: &str, required_prefix: &str, label: &str) -> Result<(), CoreError> {
    if !url.starts_with(required_prefix)
        || url.contains("..")
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(CoreError::Other(format!(
            "untrusted or malformed {label} URL: {url}"
        )));
    }
    Ok(())
}

/// Parses a GitHub `/releases/latest` JSON payload without external JSON crates,
/// enforcing security prefix checks and rejecting drafts or pre-releases.
pub fn parse_github_latest_release_json(json: &str) -> Result<ReleaseInfo, CoreError> {
    let bytes = json.as_bytes();
    let mut pos = 0usize;
    skip_ws(bytes, &mut pos);
    if bytes.get(pos) != Some(&b'{') {
        return Err(CoreError::Other(
            "GitHub release payload must be a JSON object".into(),
        ));
    }

    let mut stack: Vec<JsonContainer> = Vec::new();
    let mut tag_name: Option<String> = None;
    let mut html_url: Option<String> = None;
    let mut download_urls: Vec<String> = Vec::new();

    while pos < bytes.len() {
        skip_ws(bytes, &mut pos);
        if pos >= bytes.len() {
            break;
        }
        match bytes[pos] {
            b'{' => {
                stack.push(JsonContainer::Object {
                    expecting_key: true,
                });
                pos += 1;
            }
            b'}' => {
                match stack.pop() {
                    Some(JsonContainer::Object { .. }) => {}
                    _ => return Err(CoreError::Other("mismatched '}' in JSON".into())),
                }
                pos += 1;
                if stack.is_empty() {
                    break;
                }
            }
            b'[' => {
                stack.push(JsonContainer::Array);
                pos += 1;
            }
            b']' => {
                match stack.pop() {
                    Some(JsonContainer::Array) => {}
                    _ => return Err(CoreError::Other("mismatched ']' in JSON".into())),
                }
                pos += 1;
            }
            b',' => {
                if let Some(JsonContainer::Object { expecting_key }) = stack.last_mut() {
                    *expecting_key = true;
                }
                pos += 1;
            }
            b'"' => {
                let s = read_json_string(json, &mut pos)?;
                let is_key = match stack.last_mut() {
                    Some(JsonContainer::Object { expecting_key }) if *expecting_key => {
                        *expecting_key = false;
                        true
                    }
                    _ => false,
                };
                if is_key {
                    skip_ws(bytes, &mut pos);
                    if bytes.get(pos) != Some(&b':') {
                        return Err(CoreError::Other("expected ':' after JSON key".into()));
                    }
                    pos += 1;
                    skip_ws(bytes, &mut pos);
                    let is_top_level = stack.len() == 1;

                    match s.as_str() {
                        "tag_name" if is_top_level => {
                            tag_name = Some(read_json_string(json, &mut pos)?);
                        }
                        "html_url" if is_top_level => {
                            html_url = Some(read_json_string(json, &mut pos)?);
                        }
                        "draft" | "prerelease" => {
                            let val = read_json_primitive(json, &mut pos)?;
                            if val == "true" {
                                return Err(CoreError::Other(format!(
                                    "release has `{s}: true` and cannot be used for stable updates"
                                )));
                            } else if val != "false" {
                                return Err(CoreError::Other(format!(
                                    "invalid boolean value for `{s}`: {val}"
                                )));
                            }
                        }
                        "browser_download_url" => {
                            download_urls.push(read_json_string(json, &mut pos)?);
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                let _ = read_json_primitive(json, &mut pos)?;
            }
        }
    }

    if !stack.is_empty() {
        return Err(CoreError::Other("unterminated JSON object or array".into()));
    }

    let tag_name = tag_name
        .ok_or_else(|| CoreError::Other("missing top-level `tag_name` in release JSON".into()))?;
    let (maj, min, pat) = parse_semver(&tag_name).ok_or_else(|| {
        CoreError::Other(format!(
            "release tag `{tag_name}` is not a stable major.minor.patch version"
        ))
    })?;
    let version = format!("{maj}.{min}.{pat}");

    let html_url = html_url
        .ok_or_else(|| CoreError::Other("missing top-level `html_url` in release JSON".into()))?;
    validate_safe_url(&html_url, ALLOWED_HTML_URL_PREFIX, "html_url")?;

    let mut installer_url = None;
    let mut portable_zip_url = None;
    let mut checksums_url = None;

    for url in download_urls {
        validate_safe_url(&url, ALLOWED_DOWNLOAD_URL_PREFIX, "browser_download_url")?;
        match url.rsplit('/').next() {
            Some(INSTALLER_ASSET_NAME) => installer_url = Some(url),
            Some(PORTABLE_ZIP_ASSET_NAME) => portable_zip_url = Some(url),
            Some(CHECKSUMS_ASSET_NAME) => checksums_url = Some(url),
            _ => {}
        }
    }

    Ok(ReleaseInfo {
        version,
        tag_name,
        html_url,
        installer_url,
        portable_zip_url,
        checksums_url,
    })
}

/// Extracts the 64-character lowercase hex SHA-256 digest for `filename` from a
/// `SHA256SUMS.txt` manifest (supporting `<hex>  <file>`, `<hex> *<file>`, and paths).
pub fn parse_sha256sums(content: &str, filename: &str) -> Option<String> {
    let target = filename.trim();
    if target.is_empty() {
        return None;
    }

    for raw_line in content.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(ws_idx) = line.find([' ', '\t']) else {
            continue;
        };
        let hex_part = &line[..ws_idx];
        if hex_part.len() != 64 || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }

        let rest = line[ws_idx..].trim_start_matches([' ', '\t']);
        let path_part = rest.strip_prefix('*').unwrap_or(rest).trim();
        let base_name = path_part.rsplit(['/', '\\']).next().unwrap_or(path_part);

        if path_part == target || base_name == target {
            return Some(hex_part.to_ascii_lowercase());
        }
    }

    None
}

/// Computes the SHA-256 digest of `data` and compares it case-insensitively
/// against `expected_hex` (which must be 64 ASCII hex digits).
pub fn verify_sha256(data: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }

    let digest = Sha256::digest(data);
    let mut actual_hex = [0u8; 64];
    const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
    for (i, byte) in digest.iter().enumerate() {
        actual_hex[i * 2] = HEX_LOWER[(byte >> 4) as usize];
        actual_hex[i * 2 + 1] = HEX_LOWER[(byte & 0x0F) as usize];
    }

    let Ok(actual_str) = std::str::from_utf8(&actual_hex) else {
        return false;
    };
    actual_str.eq_ignore_ascii_case(expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver("v0.2.1"), Some((0, 2, 1)));
        assert_eq!(parse_semver("V1.10.3"), Some((1, 10, 3)));
        assert_eq!(parse_semver("  v2.0.0  "), Some((2, 0, 0)));

        // Pre-releases, build metadata, and malformed strings must be rejected
        assert_eq!(parse_semver("0.3.0-alpha.1"), None);
        assert_eq!(parse_semver("v0.3.0-rc1"), None);
        assert_eq!(parse_semver("0.3.0+20261211"), None);
        assert_eq!(parse_semver("vv0.3.0"), None);
        assert_eq!(parse_semver("0.3"), None);
        assert_eq!(parse_semver("0.3.0.1"), None);
        assert_eq!(parse_semver(""), None);

        assert!(is_newer_version("0.2.0", "0.2.1"));
        assert!(is_newer_version("v0.2.9", "v0.10.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.3.0", "0.2.9"));
        assert!(!is_newer_version("0.2.0", "0.3.0-beta.1"));
    }

    #[test]
    fn parse_sha256sums_formats_and_verify() {
        let payload = b"kasumi-release-binary";
        // Compute known digest of payload
        let digest = Sha256::digest(payload);
        let hex_upper: String = digest.iter().map(|b| format!("{b:02X}")).collect();
        let hex_lower = hex_upper.to_ascii_lowercase();

        let sums = format!(
            "\u{feff}# Release checksums\r\n\
             {hex_upper}  dist/kasumi-setup-x86_64.exe\r\n\
             {hex_lower} *kasumi-windows-x86_64.zip\r\n"
        );

        assert_eq!(
            parse_sha256sums(&sums, "kasumi-setup-x86_64.exe"),
            Some(hex_lower.clone())
        );
        assert_eq!(
            parse_sha256sums(&sums, "kasumi-windows-x86_64.zip"),
            Some(hex_lower.clone())
        );
        assert_eq!(parse_sha256sums(&sums, "other.exe"), None);

        assert!(verify_sha256(payload, &hex_lower));
        assert!(verify_sha256(payload, &hex_upper));
        assert!(!verify_sha256(b"tampered", &hex_lower));
        assert!(!verify_sha256(payload, "deadbeef"));
    }

    #[test]
    fn parse_github_release_json_handles_nesting_and_escapes() {
        let json = r#"{
            "url": "https://api.github.com/repos/misty-swan/kasumi/releases/1",
            "html_url": "https://github.com/misty-swan/kasumi/releases/tag/v0.3.0",
            "tag_name": "v0.3.0",
            "draft": false,
            "prerelease": false,
            "body": "Notes with escaped \"draft\": true and backslash \\\\ and \"tag_name\": \"v9.9.9\"",
            "author": {
                "login": "misty-swan",
                "html_url": "https://github.com/misty-swan"
            },
            "assets": [
                {
                    "name": "kasumi-setup-x86_64.exe",
                    "uploader": { "html_url": "https://github.com/misty-swan" },
                    "browser_download_url": "https://github.com/misty-swan/kasumi/releases/download/v0.3.0/kasumi-setup-x86_64.exe"
                },
                {
                    "name": "kasumi-windows-x86_64.zip",
                    "browser_download_url": "https://github.com/misty-swan/kasumi/releases/download/v0.3.0/kasumi-windows-x86_64.zip"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/misty-swan/kasumi/releases/download/v0.3.0/SHA256SUMS.txt"
                }
            ]
        }"#;

        let info = parse_github_latest_release_json(json).expect("valid release JSON");
        assert_eq!(info.version, "0.3.0");
        assert_eq!(info.tag_name, "v0.3.0");
        assert_eq!(
            info.html_url,
            "https://github.com/misty-swan/kasumi/releases/tag/v0.3.0"
        );
        assert_eq!(
            info.installer_url.as_deref(),
            Some("https://github.com/misty-swan/kasumi/releases/download/v0.3.0/kasumi-setup-x86_64.exe")
        );
        assert_eq!(
            info.portable_zip_url.as_deref(),
            Some("https://github.com/misty-swan/kasumi/releases/download/v0.3.0/kasumi-windows-x86_64.zip")
        );
        assert_eq!(
            info.checksums_url.as_deref(),
            Some("https://github.com/misty-swan/kasumi/releases/download/v0.3.0/SHA256SUMS.txt")
        );
    }

    #[test]
    fn parse_github_release_json_rejects_draft_prerelease_and_untrusted_urls() {
        let draft = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://github.com/misty-swan/kasumi/releases/tag/v0.3.0",
            "draft": true,
            "prerelease": false
        }"#;
        assert!(parse_github_latest_release_json(draft).is_err());

        let prerelease = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://github.com/misty-swan/kasumi/releases/tag/v0.3.0",
            "draft": false,
            "prerelease": true
        }"#;
        assert!(parse_github_latest_release_json(prerelease).is_err());

        let evil_html = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://evil.example.com/misty-swan/kasumi/releases/tag/v0.3.0"
        }"#;
        assert!(parse_github_latest_release_json(evil_html).is_err());

        let evil_asset = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://github.com/misty-swan/kasumi/releases/tag/v0.3.0",
            "assets": [
                {
                    "browser_download_url": "https://evil.example.com/kasumi-setup-x86_64.exe"
                }
            ]
        }"#;
        assert!(parse_github_latest_release_json(evil_asset).is_err());
    }
}
