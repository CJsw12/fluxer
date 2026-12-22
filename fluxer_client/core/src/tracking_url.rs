//! Outgoing-message URL tracking-parameter sanitizer.
//!
//! Port of `fluxer_app/src/features/messaging/utils/TrackingUrlSanitizer.ts` +
//! `UrlSanitizationUtils.ts` over the generated rules in `TrackingUrlRules.ts`.

use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;
use url::Url;

use rules::TRACKING_URL_RULES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(self) enum Encoding {
    Base64,
    Url,
    UrlComponent,
    Hex,
    Base32,
    Base45,
    Binary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(self) enum Handler {
    Patchbot,
    ProofpointUrlDefense,
    StardockEntertainment,
    Steam,
    Mjt,
    DominosNewZealand,
    RedditMail,
    RedirectingAt,
    TwitchEmail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(self) enum ReplaceText {
    Literal(&'static str),
    Pattern(&'static str),
}

pub(self) struct AmpRule {
    pub regex: Option<&'static str>,
    pub replace_text: Option<ReplaceText>,
    pub replace_with: &'static str,
    pub slice_trailing: Option<&'static str>,
}

pub(self) struct DecodeRule {
    pub param: Option<&'static str>,
    pub json_key: Option<&'static str>,
    pub encoding: Option<Encoding>,
    pub target_path: bool,
    pub handler: Option<Handler>,
}

pub(self) struct TrackingRule {
    #[allow(dead_code)]
    pub name: &'static str,
    pub match_url: bool,
    pub hosts: &'static [&'static str],
    pub pattern: &'static str,
    pub remove_params: &'static [&'static str],
    pub allow_params: &'static [&'static str],
    pub remove_from_path: &'static [&'static str],
    pub exclude: &'static [&'static str],
    pub redirect_param: Option<&'static str>,
    pub amp: Option<AmpRule>,
    pub decode: Option<DecodeRule>,
    pub remove_empty_param_values: bool,
}

struct CompiledRule {
    rule: &'static TrackingRule,
    match_re: Regex,
    remove_from_path: Vec<Regex>,
    exclude: Vec<Regex>,
    amp_regex: Option<Regex>,
    amp_replace_regex: Option<Regex>,
}

static COMPILED_RULES: LazyLock<Vec<CompiledRule>> = LazyLock::new(|| {
    TRACKING_URL_RULES
        .iter()
        .map(|rule| CompiledRule {
            rule,
            match_re: Regex::new(rule.pattern).expect("valid tracking URL match regex"),
            remove_from_path: rule
                .remove_from_path
                .iter()
                .map(|pattern| Regex::new(pattern).expect("valid tracking URL path regex"))
                .collect(),
            exclude: rule
                .exclude
                .iter()
                .map(|pattern| Regex::new(pattern).expect("valid tracking URL exclude regex"))
                .collect(),
            amp_regex: rule
                .amp
                .as_ref()
                .and_then(|amp| amp.regex)
                .map(|pattern| Regex::new(pattern).expect("valid tracking URL AMP regex")),
            amp_replace_regex: rule.amp.as_ref().and_then(|amp| match amp.replace_text {
                Some(ReplaceText::Pattern(pattern)) => {
                    Some(Regex::new(pattern).expect("valid tracking URL AMP replace regex"))
                }
                _ => None,
            }),
        })
        .collect()
});

static REDDIT_MAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https://click\.redditmail\.com/CL0/(.*?)/").unwrap());
static EMPTY_PARAM_VALUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"=(&|$)").unwrap());
static TRAILING_PUNCT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[.,;:!?。！？、，；：」』】）］》〉]+$").unwrap());
static CONTENT_SEGMENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)```.*?```|``[^`]*``|`[^`\n]*`|(?-u:\b)https?://[^\s<>'"`)\]]+"#).unwrap()
});

fn parse_http_url(value: &str) -> Option<Url> {
    let parsed = Url::parse(value).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(parsed)
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn host_matches_rule(hosts: &[&str], hostname: &str) -> bool {
    let hostname = hostname.to_ascii_lowercase();
    hosts.iter().any(|host| {
        let host = host.to_ascii_lowercase();
        hostname == host || hostname.ends_with(&format!(".{host}"))
    })
}

fn find_rules<'a>(parsed: &Url, compiled: &'a [CompiledRule]) -> Vec<&'a CompiledRule> {
    let hostname = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let href = parsed.as_str();
    compiled
        .iter()
        .filter(|rule| {
            if rule.rule.match_url {
                rule.match_re.is_match(href)
            } else if !rule.rule.hosts.is_empty() {
                host_matches_rule(rule.rule.hosts, &hostname)
            } else {
                rule.match_re.is_match(&hostname)
            }
        })
        .collect()
}

fn is_excluded(rules: &[&CompiledRule], source: &Url) -> bool {
    let target = source.as_str();
    rules
        .iter()
        .any(|rule| rule.exclude.iter().any(|pattern| pattern.is_match(target)))
}

// --------------------------------------------------------------- query helpers

struct QueryPair {
    key: String,
    value: String,
}

fn percent_decode_bytes(input: &str) -> Result<Vec<u8>, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = (bytes[i + 1] as char).to_digit(16).ok_or(())?;
            let lo = (bytes[i + 2] as char).to_digit(16).ok_or(())?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn form_decode(input: &str) -> String {
    let raw = input.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < raw.len() => {
                if let (Some(hi), Some(lo)) = (
                    (raw[i + 1] as char).to_digit(16),
                    (raw[i + 2] as char).to_digit(16),
                ) {
                    out.push(((hi << 4) | lo) as u8);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(query: &str) -> Vec<QueryPair> {
    if query.is_empty() {
        return Vec::new();
    }
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            QueryPair { key: form_decode(key), value: form_decode(value) }
        })
        .collect()
}

fn form_encode_into(out: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in value.as_bytes() {
        match byte {
            b' ' => out.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(byte as char),
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
}

fn serialize_query(pairs: &[QueryPair]) -> String {
    let mut out = String::new();
    for (index, pair) in pairs.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        form_encode_into(&mut out, &pair.key);
        out.push('=');
        form_encode_into(&mut out, &pair.value);
    }
    out
}

fn query_get<'a>(pairs: &'a [QueryPair], target: &str) -> Option<&'a str> {
    pairs.iter().find(|pair| pair.key == target).map(|pair| pair.value.as_str())
}

fn query_get_case_insensitive<'a>(pairs: &'a [QueryPair], target: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|pair| pair.key.eq_ignore_ascii_case(target))
        .map(|pair| pair.value.as_str())
}

fn query_has(pairs: &[QueryPair], target: &str) -> bool {
    pairs.iter().any(|pair| pair.key == target)
}

fn set_url_query(url: &mut Url, pairs: &[QueryPair]) {
    if pairs.is_empty() {
        url.set_query(None);
    } else {
        let serialized = serialize_query(pairs);
        url.set_query(Some(&serialized));
    }
}

// --------------------------------------------------------------- path / URL helpers

fn remove_tracking_params(url: &mut Url, rules: &[&CompiledRule], hostname: &str) -> bool {
    let mut allowed: Vec<&str> = Vec::new();
    let mut removable: Vec<&str> = Vec::new();
    for rule in rules {
        for param in rule.rule.allow_params {
            if !allowed.contains(param) {
                allowed.push(param);
            }
        }
        for param in rule.rule.remove_params {
            if !removable.contains(param) {
                removable.push(param);
            }
        }
    }
    if hostname == "youtube.com"
        || hostname.ends_with(".youtube.com")
        || hostname == "youtu.be"
        || hostname.ends_with(".youtu.be")
        || hostname == "youtube-nocookie.com"
        || hostname.ends_with(".youtube-nocookie.com")
    {
        for param in ["si", "is", "pp"] {
            if !removable.contains(&param) {
                removable.push(param);
            }
        }
    }
    let mut pairs = parse_query(url.query().unwrap_or(""));
    let mut changed = false;
    for param in removable {
        if allowed.contains(&param) || !query_has(&pairs, param) {
            continue;
        }
        pairs.retain(|pair| pair.key != param);
        changed = true;
    }
    if changed {
        set_url_query(url, &pairs);
    }
    changed
}

fn remove_tracking_path_parts(url: &mut Url, rules: &[&CompiledRule]) -> bool {
    let original = url.path().to_owned();
    let mut pathname = original.clone();
    for rule in rules {
        for pattern in &rule.remove_from_path {
            pathname = pattern.replacen(&pathname, 1, "").into_owned();
        }
    }
    if pathname == original {
        return false;
    }
    url.set_path(&pathname);
    true
}

fn preserve_source_hash(target: &str, source: &Url) -> String {
    let source_str = source.as_str();
    let hash_pos = source_str.find('#');
    let source_hash = hash_pos.map(|pos| &source_str[pos..]);
    let has_empty_hash = source_hash.is_some_and(|hash| hash == "#");
    let Some(source_hash) = source_hash else {
        return target.to_owned();
    };
    if source_hash.len() <= 1 {
        if has_empty_hash && !target.contains('#') {
            return format!("{target}#");
        }
        return target.to_owned();
    }
    let mut result = target.to_owned();
    if let Some(pos) = result.find('#') {
        result.truncate(pos);
    }
    result.push_str(source_hash);
    result
}

// --------------------------------------------------------------- decoders

fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = percent_decode_bytes(value).ok()?;
    String::from_utf8(bytes).ok()
}

fn decode_uri(value: &str) -> Option<String> {
    let is_reserved = |byte: u8| matches!(byte, b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#');
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let byte = ((hi << 4) | lo) as u8;
            if is_reserved(byte) {
                out.push(b'%');
                out.push(bytes[i + 1]);
                out.push(bytes[i + 2]);
            } else {
                out.push(byte);
            }
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_base64_atob(value: &str) -> Result<Vec<u8>, ()> {
    let mut cleaned: Vec<u8> = value
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    while cleaned.last() == Some(&b'=') {
        cleaned.pop();
    }
    if cleaned.len() % 4 == 1 {
        return Err(());
    }
    let mut padded = cleaned.clone();
    while padded.len() % 4 != 0 {
        padded.push(b'=');
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&padded)
        .map_err(|_| ())?;
    Ok(decoded)
}

fn bytes_to_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

fn decode_hex(value: &str) -> String {
    if value.len() % 2 != 0 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return value.to_owned();
    }
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).unwrap();
        let lo = (bytes[i + 1] as char).to_digit(16).unwrap();
        out.push(char::from(((hi << 4) | lo) as u8));
        i += 2;
    }
    out
}

fn decode_value(value: &str, encoding: Encoding) -> String {
    match encoding {
        Encoding::Base64 => match decode_base64_atob(value) {
            Ok(bytes) => bytes_to_latin1(&bytes),
            Err(()) => value.to_owned(),
        },
        Encoding::Url => decode_uri(value).unwrap_or_else(|| value.to_owned()),
        Encoding::UrlComponent => decode_uri_component(value).unwrap_or_else(|| value.to_owned()),
        Encoding::Hex => decode_hex(value),
        Encoding::Base32 | Encoding::Base45 | Encoding::Binary => value.to_owned(),
    }
}

fn decode_json_target(decoded: &str, key: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(decoded).ok()?;
    let object = parsed.as_object()?;
    let target = object.get(key)?;
    target.as_str().map(str::to_owned)
}

struct DecodeContext<'a> {
    original_url: &'a str,
    decoded: &'a str,
    last_path: &'a str,
    pairs: &'a [QueryPair],
}

fn decode_handler_target(handler: Handler, context: DecodeContext<'_>) -> Option<String> {
    match handler {
        Handler::Patchbot => {
            let replaced = context.decoded.replace("%3D", "=");
            let target = replaced.split('|').nth(2)?;
            if target.is_empty() {
                return None;
            }
            decode_uri_component(target)
        }
        Handler::ProofpointUrlDefense => {
            let target = query_get(context.pairs, "u")?;
            if target.is_empty() {
                return None;
            }
            let decoded = decode_uri_component(&target.replace('-', "%"))?;
            Some(decoded.replace('_', "/").replace("%2F", "/"))
        }
        Handler::StardockEntertainment => {
            let decoded = match decode_base64_atob(context.last_path) {
                Ok(bytes) => bytes_to_latin1(&bytes),
                Err(()) => context.last_path.to_owned(),
            };
            Some(decoded.replacen("watch>v=", "watch?v=", 1))
        }
        Handler::Steam => {
            let target = context
                .original_url
                .split_once("%3Eutm_")
                .map_or(context.original_url, |(before, _)| before);
            Some(target.to_owned())
        }
        Handler::Mjt | Handler::DominosNewZealand => match decode_base64_atob(context.last_path) {
            Ok(bytes) => Some(bytes_to_latin1(&bytes)),
            Err(()) => Some(context.last_path.to_owned()),
        },
        Handler::RedditMail => {
            let captures = REDDIT_MAIL_RE.captures(context.original_url)?;
            let target = captures.get(1)?.as_str();
            if target.is_empty() {
                return None;
            }
            decode_uri_component(target)
        }
        Handler::RedirectingAt => {
            let Some((host, target)) = context.original_url.split_once("?id") else {
                return Some(context.original_url.to_owned());
            };
            if host != "https://go.redirectingat.com/" {
                return Some(context.original_url.to_owned());
            }
            if target.is_empty() {
                return Some(context.original_url.to_owned());
            }
            let decoded = decode_uri_component(target)?;
            let constructed = format!("{host}?id={decoded}");
            let parsed = Url::parse(&constructed).ok()?;
            let pairs = parse_query(parsed.query().unwrap_or(""));
            query_get(&pairs, "url").map(str::to_owned)
        }
        Handler::TwitchEmail => {
            let parsed: serde_json::Value = serde_json::from_str(context.decoded).ok()?;
            let object = parsed.as_object()?;
            if object.get("name").and_then(|v| v.as_str()) != Some("twitch_favorite_up") {
                return None;
            }
            let channel = object.get("channel").and_then(|v| v.as_str())?;
            Some(format!("https://www.twitch.tv/{channel}"))
        }
    }
}

fn resolve_encoded_decode_target(
    parsed: &Url,
    decode: &DecodeRule,
    last_path: &str,
) -> Option<String> {
    if decode.target_path {
        return Some(last_path.to_owned());
    }
    let param = decode.param?;
    let pairs = parse_query(parsed.query().unwrap_or(""));
    query_get(&pairs, param).map(str::to_owned)
}

fn resolve_decoded_url(parsed: &Url, rules: &[&CompiledRule]) -> Option<String> {
    let path = parsed.path();
    let last_path = path.rsplit('/').next().unwrap_or("");
    let pairs = parse_query(parsed.query().unwrap_or(""));
    for rule in rules {
        let Some(decode) = rule.rule.decode.as_ref() else {
            continue;
        };
        let Some(encoded) = resolve_encoded_decode_target(parsed, decode, last_path) else {
            continue;
        };
        let encoding = decode.encoding.unwrap_or(Encoding::Base64);
        let decoded = decode_value(&encoded, encoding);
        let target = if let Some(handler) = decode.handler {
            decode_handler_target(
                handler,
                DecodeContext {
                    original_url: parsed.as_str(),
                    decoded: &decoded,
                    last_path,
                    pairs: &pairs,
                },
            )
        } else if let Some(key) = decode.json_key {
            decode_json_target(&decoded, key)
        } else {
            Some(decoded)
        };
        if let Some(target) = target
            && !target.is_empty()
            && parse_http_url(&target).is_some()
        {
            return Some(target);
        }
    }
    None
}

fn resolve_redirect(parsed: &Url, rules: &[&CompiledRule]) -> Option<String> {
    let pairs = parse_query(parsed.query().unwrap_or(""));
    for rule in rules {
        let Some(redirect_param) = rule.rule.redirect_param else {
            continue;
        };
        let Some(target) = query_get_case_insensitive(&pairs, redirect_param) else {
            continue;
        };
        if !target.is_empty() && parse_http_url(target).is_some() {
            return Some(target.to_owned());
        }
        if !target.is_empty()
            && let Some(decoded) = decode_uri_component(target)
            && !decoded.is_empty()
            && parse_http_url(&decoded).is_some()
        {
            return Some(decoded);
        }
    }
    None
}

// --------------------------------------------------------------- AMP

fn apply_amp_rewrite(value: &str, rule: &CompiledRule) -> (String, bool) {
    let Some(amp) = rule.rule.amp.as_ref() else {
        return (value.to_owned(), false);
    };
    let mut result = value.to_owned();
    let mut resolved_target = false;
    if let Some(text) = amp.replace_text {
        match text {
            ReplaceText::Literal(text) => {
                result = result.replacen(text, amp.replace_with, 1);
            }
            ReplaceText::Pattern(_) => {
                if let Some(regex) = &rule.amp_replace_regex {
                    result = regex.replace_all(&result, amp.replace_with).into_owned();
                }
            }
        }
    }
    if let Some(regex) = &rule.amp_regex
        && let Some(captures) = regex.captures(&result)
        && let Some(target) = captures.get(1)
    {
        let target = target.as_str();
        if !target.is_empty()
            && let Some(decoded) = decode_uri_component(target)
            && !decoded.is_empty()
        {
            let has_http = decoded.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"));
            let has_https = decoded.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"));
            let candidate = if has_http || has_https { decoded } else { format!("https://{decoded}") };
            if parse_http_url(&candidate).is_some() {
                result = candidate;
                resolved_target = true;
            }
        }
    }
    if let Some(slice) = amp.slice_trailing
        && !slice.is_empty()
        && result.ends_with(slice)
    {
        let new_len = result.len() - slice.len();
        result.truncate(new_len);
    }
    if result.ends_with("%3Famp") {
        let new_len = result.len() - 6;
        result.truncate(new_len);
    }
    if result.ends_with("amp/") {
        let new_len = result.len() - 4;
        result.truncate(new_len);
    }
    (result, resolved_target)
}

fn remove_amp_wrappers(value: &str, rules: &[&CompiledRule]) -> (String, bool) {
    let mut result = value.to_owned();
    let mut resolved_target = false;
    for rule in rules {
        if rule.rule.amp.is_none() {
            continue;
        }
        let (rewritten, resolved) = apply_amp_rewrite(&result, rule);
        result = rewritten;
        resolved_target = resolved_target || resolved;
    }
    (result, resolved_target)
}

// --------------------------------------------------------------- main sanitizer

fn sanitize_tracking_url_at_depth(value: &str, depth: u32) -> String {
    const MAX_REWRITE_DEPTH: u32 = 2;
    let Some(source) = parse_http_url(value) else {
        return value.to_owned();
    };
    let rules = find_rules(&source, &COMPILED_RULES);
    if is_excluded(&rules, &source) {
        return value.to_owned();
    }
    if let Some(redirect) = resolve_redirect(&source, &rules)
        && !redirect.is_empty()
        && depth < MAX_REWRITE_DEPTH
    {
        let sanitized = sanitize_tracking_url_at_depth(&preserve_source_hash(&redirect, &source), depth + 1);
        if utf16_len(&sanitized) <= utf16_len(value) {
            return sanitized;
        }
        return value.to_owned();
    }
    let hostname = source.host_str().unwrap_or("").to_ascii_lowercase();
    let mut url = source.clone();
    let mut changed = remove_tracking_params(&mut url, &rules, &hostname);
    changed = remove_tracking_path_parts(&mut url, &rules) || changed;
    let source_href = url.as_str().to_owned();
    let (result, resolved_target) = remove_amp_wrappers(&source_href, &rules);
    changed = result != source_href || changed;
    let mut result = result;
    if resolved_target && depth < MAX_REWRITE_DEPTH {
        let sanitized = sanitize_tracking_url_at_depth(
            &preserve_source_hash(&result, &source),
            depth + 1,
        );
        changed = sanitized != result || changed;
        result = sanitized;
    }
    let Some(amp_url) = parse_http_url(&result) else {
        return value.to_owned();
    };
    if let Some(decoded) = resolve_decoded_url(&amp_url, &rules)
        && !decoded.is_empty()
        && depth < MAX_REWRITE_DEPTH
    {
        result = sanitize_tracking_url_at_depth(&preserve_source_hash(&decoded, &source), depth + 1);
        changed = true;
    }
    if rules.iter().any(|rule| rule.rule.remove_empty_param_values) {
        let without_empty = EMPTY_PARAM_VALUE_RE.replace_all(&result, "$1").into_owned();
        changed = without_empty != result || changed;
        result = without_empty;
    }
    if !changed || utf16_len(&result) > utf16_len(value) {
        return value.to_owned();
    }
    result
}

/// `sanitizeTrackingURL` from `TrackingUrlSanitizer.ts`.
pub fn sanitize_tracking_url(value: &str) -> String {
    sanitize_tracking_url_at_depth(value, 0)
}

fn sanitize_urls_in_content(content: &str) -> String {
    if content.is_empty() {
        return content.to_owned();
    }
    let mut out = String::with_capacity(content.len());
    let mut last = 0;
    for matched in CONTENT_SEGMENT_RE.find_iter(content) {
        out.push_str(&content[last..matched.start()]);
        let segment = matched.as_str();
        if segment.starts_with('`') {
            out.push_str(segment);
        } else {
            let suffix = TRAILING_PUNCT_RE
                .find(segment)
                .map_or("", |m| m.as_str());
            let trimmed = &segment[..segment.len() - suffix.len()];
            out.push_str(&sanitize_tracking_url(trimmed));
            out.push_str(suffix);
        }
        last = matched.end();
    }
    out.push_str(&content[last..]);
    out
}

/// `maybeSanitizeOutgoingMessage` from `UrlSanitizationUtils.ts`.
pub fn maybe_sanitize_outgoing_message(content: &str, enabled: bool) -> String {
    if content.is_empty() || !enabled {
        return content.to_owned();
    }
    sanitize_urls_in_content(content)
}

// The generated rules file lives next to this module and is included as a private module.
#[path = "tracking_url_rules.rs"]
mod rules;

#[cfg(test)]
mod tests {
    use super::*;

    fn cases() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "https://example.com/page?utm_source=news&id=5#top",
                "https://example.com/page?id=5#top",
            ),
            ("https://example.com/page?utm_source=news", "https://example.com/page"),
            (
                "https://example.com/page?gclid=abc&fbclid=def&keep=1",
                "https://example.com/page?keep=1",
            ),
            (
                "https://www.amazon.com/dp/B0TEST?tag=foo&psc=1&ref=abc&th=1",
                "https://www.amazon.com/dp/B0TEST?th=1",
            ),
            (
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=abc&feature=share&t=12s",
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=12s",
            ),
            (
                "https://youtu.be/dQw4w9WgXcQ?si=xyz&t=30",
                "https://youtu.be/dQw4w9WgXcQ?t=30",
            ),
            (
                "https://www.google.com/amp/s/example.com/article?utm_source=amp",
                "https://example.com/article",
            ),
            (
                "https://www.google.com/amp/s/example.com/article",
                "https://example.com/article",
            ),
            (
                "https://cdn.ampproject.org/v/s/example.com/amp/article?amp_js_v=0.1#aoh",
                "https://example.com/amp/article#aoh",
            ),
            ("https://www.nbcnews.com/news/amp/story?fbclid=1", "https://www.nbcnews.com/news/story"),
            ("https://www.cnn.com/cnn/amp/story?hpt=1", "https://www.cnn.com/cnn/amp/story"),
            (
                "https://www.theguardian.com/world/2024?INTCMP=abc&CMP=twt_gu",
                "https://www.theguardian.com/world/2024?CMP=twt_gu",
            ),
            (
                "https://example.com/?utm_source=x&q=hello%20world&empty=#frag",
                "https://example.com/?q=hello+world&empty=#frag",
            ),
            ("https://example.com/path?utm_medium=email&utm_campaign=foo", "https://example.com/path"),
            (
                "https://www.facebook.com/sharer/sharer.php?u=https%3A%2F%2Fexample.com%2F%3Futm_source%3Dfb&utm_source=facebook",
                "https://www.facebook.com/sharer/sharer.php?u=https%3A%2F%2Fexample.com%2F%3Futm_source%3Dfb&utm_source=facebook",
            ),
            (
                "https://www.reddit.com/r/rust/comments/abc/title/?share_id=1&utm_source=share&context=3",
                "https://www.reddit.com/r/rust/comments/abc/title/?context=3",
            ),
            (
                "https://open.spotify.com/track/abc?si=123&utm_source=copy",
                "https://open.spotify.com/track/abc",
            ),
            (
                "https://www.instagram.com/p/abc/?igsh=xyz&utm_source=ig_web_copy_link",
                "https://www.instagram.com/p/abc/",
            ),
            ("https://t.co/abc", "https://t.co/abc"),
            (
                "https://example.com/?a=1&utm_source=x&utm_source=y&b=2",
                "https://example.com/?a=1&b=2",
            ),
            (
                "https://www.google.com/url?q=https://example.com/page%3Futm_source%3Dgoogle&sa=D",
                "https://www.google.com/url?q=https://example.com/page%3Futm_source%3Dgoogle&sa=D",
            ),
            (
                "https://example.com/search?q=rust+lang&utm_term=foo%20bar",
                "https://example.com/search?q=rust+lang",
            ),
            (
                "https://www.audible.com/pd/B08?qid=123&sr=1-1&pf_rd_p=abc&ref=xyz",
                "https://www.audible.com/pd/B08",
            ),
            (
                "https://www.bandcamp.com/album/test?from=search&search_item_id=123",
                "https://www.bandcamp.com/album/test",
            ),
            (
                "https://www.twitch.tv/videos/123?tt_medium=live&tt_content=embed",
                "https://www.twitch.tv/videos/123",
            ),
            (
                "https://www.twitch.tv/r/e/abc123?tt_medium=email",
                "https://www.twitch.tv/r/e/abc123",
            ),
            (
                "https://click.redditmail.com/CL0/https%3A%2F%2Fexample.com%2Fpath/1/abc",
                "https://example.com/path",
            ),
            (
                "https://urldefense.proofpoint.com/v2/url?u=https-3A__example.com_foo_bar&d=abc",
                "https://example.com/foo/bar",
            ),
            (
                "https://redirectingat.com/?id=123&url=https%3A%2F%2Fexample.com%2Fpage%3Futm_source%3Dx",
                "https://example.com/page",
            ),
            (
                "https://go.redirectingat.com/?id=123&url=https%3A%2F%2Fexample.com%2Fpage%3Futm_source%3Dx",
                "https://example.com/page",
            ),
            ("https://away.example.com/?utm_source=x", "https://away.example.com/"),
            (
                "https://www.google.com/search?q=test&ved=123&ei=abc&sourceid=chrome",
                "https://www.google.com/search?q=test",
            ),
            (
                "https://www.bing.com/search?q=test&utm_source=bing",
                "https://www.bing.com/search?q=test",
            ),
            ("https://example.com/path/amp/?utm_source=x", "https://example.com/path/amp/"),
            (
                "https://www.mirror.co.uk/news/story.amp?utm_source=x",
                "https://www.mirror.co.uk/news/story",
            ),
            ("https://www.the-sun.com/news/story/amp/", "https://www.the-sun.com/news/story/"),
            ("https://m10news.com/story?amp=1", "https://m10news.com/story"),
            (
                "https://www.vi-control.net/community/threads/abc/?source=https%3A%2F%2Fvi-control.net%2Fcommunity",
                "https://www.vi-control.net/community/threads/abc/?source=https%3A%2F%2Fvi-control.net%2Fcommunity",
            ),
            (
                "https://www.vi-control.net/community/threads/abc/?source=https://vi-control.net/community",
                "https://www.vi-control.net/community/threads/abc/",
            ),
            ("https://www.skimsresources.com/?id=1", "https://www.skimsresources.com/?id=1"),
            (
                "https://newsletter.manor.ch/path?user_id_1=abc&empty=&keep=1",
                "https://newsletter.manor.ch/path?empty&keep=1",
            ),
            (
                "https://www.fernsehlotterie.de/path?utm_source=x&empty=&a=1",
                "https://www.fernsehlotterie.de/path?empty&a=1",
            ),
            (
                "https://steamcommunity.com/linkfilter/?u=https%3A%2F%2Fexample.com%2Fpath%3Futm_source%3Dsteam",
                "https://example.com/path",
            ),
            ("https://amp.scmp.com/news/article?utm_source=x", "https://scmp.com/news/article"),
            ("https://amp.dw.com/en/story", "https://dw.com/en/story"),
            (
                "https://www.tvguide.com/tvshows/story#link=https://example.com/a?utm_source=x",
                "https://www.tvguide.com/tvshows/story",
            ),
            (
                "https://awstrack.me/L0/https:%2F%2Fexample.com%2Fpath%3Futm_source%3Daws/1/abc",
                "https://example.com/path",
            ),
            ("https://shop.example/?utm_source=x#", "https://shop.example/#"),
            (
                "https://example.com/a?q=a+b&utm_source=x",
                "https://example.com/a?q=a+b",
            ),
        ]
    }

    #[test]
    fn fixed_input_sanitizer_matches_official_reference() {
        assert!(!COMPILED_RULES.is_empty());
        for (input, expected) in cases() {
            assert_eq!(sanitize_tracking_url(input), expected, "input: {input}");
        }
    }

    #[test]
    fn outgoing_message_sanitization_skips_code_spans_and_keeps_punctuation() {
        let content = "Check https://example.com/a?utm_source=x, and `https://example.com/b?utm_source=y` plus ```https://example.com/c?utm_source=z``` and (https://www.youtube.com/watch?v=1&si=abc)!";
        assert_eq!(
            maybe_sanitize_outgoing_message(content, true),
            "Check https://example.com/a, and `https://example.com/b?utm_source=y` plus ```https://example.com/c?utm_source=z``` and (https://www.youtube.com/watch?v=1)!"
        );
        assert_eq!(maybe_sanitize_outgoing_message(content, false), content);
        assert_eq!(maybe_sanitize_outgoing_message("", true), "");
        assert_eq!(
            sanitize_tracking_url("not a url?utm_source=x"),
            "not a url?utm_source=x"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("참고https://example.com/?utm_source=x", true),
            "참고https://example.com/"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("foo_https://example.com/?utm_source=x", true),
            "foo_https://example.com/?utm_source=x"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("한글 https://example.com/a?utm_source=x.", true),
            "한글 https://example.com/a."
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("https://example.com/?q=%41%&utm_source=x", true),
            "https://example.com/?q=A%25"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("https://example.com/?utm_source=x。", true),
            "https://example.com/。"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("https://example.com/?utm_source=abc，def&keep=1", true),
            "https://example.com/?keep=1"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("https://example.com/?utm_source=a！b&keep=1", true),
            "https://example.com/?keep=1"
        );
        // Percent-encoding `한글` expands the URL beyond the input length, so the length guard keeps it unchanged;
        // a longer tracking parameter still strips cleanly while keeping the CJK path.
        assert_eq!(
            maybe_sanitize_outgoing_message("https://ko.wikipedia.org/wiki/한글?utm_source=x", true),
            "https://ko.wikipedia.org/wiki/한글?utm_source=x"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message(
                "https://ko.wikipedia.org/wiki/한글?utm_source=very_long_tracking_param_value",
                true
            ),
            "https://ko.wikipedia.org/wiki/%ED%95%9C%EA%B8%80"
        );
        assert_eq!(
            maybe_sanitize_outgoing_message("참고:https://example.com/a?utm_source=x", true),
            "참고:https://example.com/a"
        );
    }
}
