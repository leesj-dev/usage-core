//! Published rates that the pinned tokscale-core does not apply. `prices.rs` holds the models whose price
//! changed over time; this file holds the modifiers of a single request.
//!
//! Costs a provider recorded itself are never changed, and a price in `custom-pricing.json` stands over
//! the dated tables. Sources, read 2027-01-01:
//! - <https://developers.openai.com/api/docs/pricing>: Fast is 2.5x for GPT-5.5 and 2x for the rest; Flex
//!   is half on the models that have it; Ultrafast is 6x for GPT-6 Astra and GPT-6.1 Sol, and for GPT-6.2
//!   Astra and Sol 3x through February 28, 2027 (Pacific) and 6x after.
//! - <https://help.openai.com/en/articles/20001106-codex-rate-card>: Codex auto-review is free when signed
//!   in with ChatGPT. Announced October 6, 2026; logs do not say how the user signed in, and no model or
//!   API price is published for it. Earlier requests keep tokscale's own partial estimate.
//! - <https://platform.claude.com/docs/en/build-with-claude/fast-mode> and its archived copies: Claude fast
//!   mode, which prompt caching multipliers apply on top of. Opus 4.6 and 4.7 had it at six times their
//!   list price. At Opus 4.6's launch, requests over 200K input tokens cost twice as much again (gone by
//!   February 27, 2026) and Claude Code took half off through February 16 (Pacific).
//! - <https://platform.claude.com/docs/en/about-claude/pricing>: US-only inference is 1.1x, and a web
//!   search is $10 per thousand.
//! - <https://aws.amazon.com/bedrock/pricing/>, <https://platform.minimax.io/docs/pricing/overview> and
//!   <https://ai.google.dev/gemini-api/docs/pricing>: Priority and Flex on those hosts, where a log records
//!   the tier.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use memchr::memmem;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokscale_core::pricing::custom::CustomPricing;
use tokscale_core::sessions::{CostSource, EstimateStatus};
use tokscale_core::UnifiedMessage;

use crate::prices;

/// 2026-10-06T00:00:00Z. The announcement gives a date, not a time.
const AUTO_REVIEW_FREE_SINCE: i64 = 1_791_244_800_000;
/// 2027-03-01T00:00:00-08:00.
const GPT_6_2_ULTRAFAST_PROMOTION_END: i64 = 1_803_888_000_000;

/// 2026-02-17T00:00:00-08:00.
const CLAUDE_CODE_FAST_DISCOUNT_END: i64 = 1_771_315_200_000;
/// 2026-02-27T00:00:00Z.
const OPUS_4_6_FAST_LONG_END: i64 = 1_772_150_400_000;
const WEB_SEARCH_DOLLARS: f64 = 0.01;

/// The multiple of the Standard rate that a request's processing tier costs.
fn tier_factor(provider: &str, model: &str, tier: &str, timestamp: i64) -> f64 {
    if matches!(provider, "openai" | "openai-codex") {
        return match tier {
            "priority" | "fast" if model == "gpt-5.5" => 2.5,
            "priority" | "fast" => 2.0,
            "flex"
                if matches!(
                    model,
                    "gpt-6-astra"
                        | "gpt-6.1-sol"
                        | "gpt-6.1-terra"
                        | "gpt-6-luna"
                        | "gpt-6-sol"
                        | "gpt-5.6-sol"
                        | "gpt-5.6-terra"
                        | "gpt-5.6-luna"
                        | "gpt-5.5"
                        | "gpt-5.5-pro"
                        | "gpt-5.4"
                        | "gpt-5.4-pro"
                        | "gpt-5.4-mini"
                        | "gpt-5.4-nano"
                        | "gpt-5.2"
                        | "gpt-5.1"
                ) =>
            {
                0.5
            }
            "ultrafast" if matches!(model, "gpt-6-astra" | "gpt-6.1-sol") => 6.0,
            "ultrafast" if matches!(model, "gpt-6.2-astra" | "gpt-6.2-sol") => {
                if timestamp < GPT_6_2_ULTRAFAST_PROMOTION_END {
                    3.0
                } else {
                    6.0
                }
            }
            _ => 1.0,
        };
    }
    let (priority, flex) = if provider.contains("bedrock") {
        (1.75, 0.5)
    } else if provider.contains("minimax") {
        (1.5, 1.0)
    } else if provider == "google" {
        (1.8, 0.5)
    } else {
        return 1.0;
    };
    match tier {
        "priority" => priority,
        "flex" | "batch" => flex,
        _ => 1.0,
    }
}

fn claude_fast_factor(model: &str) -> Option<f64> {
    match prices::claude_model(model) {
        "claude-fable-5-2" | "claude-mythos-5-2" | "claude-opus-5-6" | "claude-opus-5-5"
        | "claude-opus-5" | "claude-opus-4-8" => Some(2.0),
        "claude-opus-4-7" | "claude-opus-4-6" => Some(6.0),
        _ => None,
    }
}

/// What a Claude Code log records about a request that changes its price and tokscale does not read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Modifiers {
    pub fast: bool,
    pub us_only: bool,
    pub web_searches: u32,
}

/// A scan can include clients implicitly. Check the actual rows before walking Claude's
/// project directory, even when the cache is warm.
pub(crate) fn apply_with_logs(
    messages: &mut [UnifiedMessage],
    load: impl FnOnce() -> HashMap<String, Modifiers>,
) {
    let requests = if messages
        .iter()
        .any(|m| &*m.client == "claude" && m.dedup_key.is_some())
    {
        load()
    } else {
        HashMap::new()
    };
    apply(messages, &requests);
}

/// Applies the rules to messages tokscale has already priced. `requests` holds Claude Code's modified
/// requests by dedup key, from [`claude_requests`].
pub fn apply(messages: &mut [UnifiedMessage], requests: &HashMap<String, Modifiers>) {
    apply_over(messages, requests, &CustomPricing::load_from_default_path());
}

fn apply_over(
    messages: &mut [UnifiedMessage],
    requests: &HashMap<String, Modifiers>,
    custom: &CustomPricing,
) {
    for message in messages {
        if message.cost_source == CostSource::ProviderReported
            || message.model_attribution_conflicted
            || message.estimate_status == EstimateStatus::Authoritative
        {
            continue;
        }
        if &*message.client == "codex"
            && &*message.model_id == "codex-auto-review"
            && message.timestamp >= AUTO_REVIEW_FREE_SINCE
        {
            message.cost = 0.0;
            message.estimate_status = EstimateStatus::CurrentEstimate;
            continue;
        }
        apply_to(
            message,
            message
                .dedup_key
                .as_ref()
                .filter(|_| &*message.client == "claude")
                .and_then(|key| requests.get(key))
                .copied()
                .unwrap_or_default(),
            custom,
        );
    }
}

fn apply_to(message: &mut UnifiedMessage, modifiers: Modifiers, custom: &CustomPricing) {
    let provider = message.provider_id.to_string();
    let at = message.timestamp;
    let model = message.model_id.to_string();
    // A `-fast` model name is how some clients record OpenAI's Fast tier.
    let (model, suffix) = match model.strip_suffix("-fast") {
        Some(base) if matches!(provider.as_str(), "openai" | "openai-codex") => (base, true),
        _ => (model.as_str(), false),
    };
    let tier = message.service_tier.as_deref().or(suffix.then_some("fast"));
    let fast = modifiers.fast.then(|| claude_fast_factor(model));
    let opus_4_6_launch = prices::claude_model(model) == "claude-opus-4-6";
    // Fast mode has no long-context rate, except at Opus 4.6's launch.
    let long = !modifiers.fast || (opus_4_6_launch && at < OPUS_4_6_FAST_LONG_END);
    let single = message.message_count <= 1;

    let dated = match custom.lookup_with_provider_key(&message.model_id, Some(&provider)) {
        Some(_) => None,
        None => prices::cost(&provider, model, at, &message.tokens, single, long),
    };
    let mut cost = match dated {
        // A dated price is the Standard one, so the whole tier multiple applies.
        Some(standard) => {
            message.estimate_status = EstimateStatus::CurrentEstimate;
            standard * tier.map_or(1.0, |tier| tier_factor(&provider, model, tier, at))
        }
        None => {
            if !matches!(
                message.estimate_status,
                EstimateStatus::CurrentEstimate | EstimateStatus::PartialEstimate
            ) {
                return;
            }
            // tokscale already charged OpenAI's priority and fast requests twice the Standard rate.
            let applied = match tier {
                Some("priority" | "fast")
                    if matches!(provider.as_str(), "openai" | "openai-codex") =>
                {
                    2.0
                }
                _ => 1.0,
            };
            message.cost
                * tier.map_or(1.0, |tier| {
                    tier_factor(&provider, model, tier, at) / applied
                })
        }
    };
    match fast {
        Some(Some(factor)) => {
            cost *= factor;
            if opus_4_6_launch && at < CLAUDE_CODE_FAST_DISCOUNT_END {
                cost *= 0.5;
            }
        }
        // A fast request of a model without a published fast rate has no known price.
        Some(None) => message.estimate_status = EstimateStatus::Unpriced,
        None => {}
    }
    if modifiers.us_only {
        cost *= 1.1;
    }
    message.cost = cost + f64::from(modifiers.web_searches) * WEB_SEARCH_DOLLARS;
}

/// The modified requests in Claude Code's logs, by `message id:request id`. tokscale reads none of these
/// fields, so this looks for them. A file is searched again only when it changed.
pub fn claude_requests(home: Option<&Path>) -> HashMap<String, Modifiers> {
    claude_logs(
        home,
        #[cfg(feature = "projects")]
        &mut HashMap::new(),
    )
}

/// Reuse the session logs already read for pricing. The parser supplies only the
/// encoded directory name, where a dash can be a separator or a literal dash.
pub(crate) fn claude_logs(
    home: Option<&Path>,
    #[cfg(feature = "projects")] folders: &mut HashMap<String, String>,
) -> HashMap<String, Modifiers> {
    // As in tokscale, naming a home ignores the environment.
    let config = match home {
        Some(home) => Some(home.join(".claude")),
        None => std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|home| home.join(".claude"))),
    };
    let Some(root) = config.map(|config| config.join("projects")) else {
        return HashMap::new();
    };
    let mut files = Vec::new();
    collect_jsonl(&root, &mut files, &mut HashSet::new());
    #[cfg(not(feature = "projects"))]
    let cache = "claude-request-modifiers.json";
    #[cfg(feature = "projects")]
    let cache = "claude-request-modifiers-v2.json";
    let path = tokscale_core::paths::get_cache_dir().join(cache);
    let known = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let found = search(&files, &known);
    if found != known {
        // Without the cache the next call only searches again.
        let _ = save(&path, &found);
    }
    #[cfg(feature = "projects")]
    for (path, file) in &found {
        if let (Some(cwd), Some(session)) = (&file.cwd, path.file_stem().and_then(|s| s.to_str())) {
            if path.parent().and_then(Path::parent) == Some(root.as_path()) {
                folders.insert(session.to_owned(), cwd.clone());
            }
        }
    }
    found.into_values().flat_map(|file| file.requests).collect()
}

/// What an unchanged file held (rename the cache file when `modified_requests` changes) when it was last searched.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Searched {
    size: u64,
    /// Modification time, nanoseconds since 1970.
    modified: u64,
    #[cfg(feature = "projects")]
    cwd: Option<String>,
    requests: BTreeMap<String, Modifiers>,
}

type SearchedFiles = BTreeMap<PathBuf, Searched>;

fn save(path: &Path, files: &SearchedFiles) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, serde_json::to_vec(files)?)
        .and_then(|()| std::fs::rename(&temporary, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
}

/// Searches the files that changed since `known`.
fn search(files: &[PathBuf], known: &SearchedFiles) -> SearchedFiles {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut found = Vec::new();
                    while let Some(path) =
                        files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        if let Some(file) = search_file(path, known.get(path)) {
                            found.push((path.clone(), file));
                        }
                    }
                    found
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    })
}

fn search_file(path: &Path, known: Option<&Searched>) -> Option<Searched> {
    // Read before the contents, so a later write is searched next time.
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let (size, modified) = (metadata.len(), modified.as_nanos() as u64);
    if let Some(known) = known.filter(|known| (known.size, known.modified) == (size, modified)) {
        return Some(known.clone());
    }
    let bytes = std::fs::read(path).ok()?;
    #[cfg(feature = "projects")]
    #[derive(Deserialize)]
    struct Location {
        cwd: String,
    }
    #[cfg(feature = "projects")]
    let cwd = bytes
        .split(|&b| b == b'\n')
        .filter(|line| memmem::find(line, b"\"cwd\"").is_some())
        .find_map(|line| {
            serde_json::from_slice::<Location>(line)
                .ok()
                .map(|m| m.cwd)
                .filter(|cwd| Path::new(cwd).is_absolute())
        });
    Some(Searched {
        #[cfg(feature = "projects")]
        cwd,
        size,
        modified,
        requests: modified_requests(&bytes),
    })
}

fn collect_jsonl(dir: &Path, files: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let Ok(real) = dir.canonicalize() else { return };
    if !seen.insert(real) {
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl(&path, files, seen);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            files.push(path);
        }
    }
}

fn modified_requests(bytes: &[u8]) -> BTreeMap<String, Modifiers> {
    let mut found = BTreeMap::new();
    let marks: [&[u8]; 3] = [
        b"\"speed\":\"fast\"",
        b"\"inference_geo\":\"us\"",
        b"\"web_search_requests\":",
    ];
    let marked = |text: &[u8]| {
        memmem::find(text, marks[0]).is_some()
            || memmem::find(text, marks[1]).is_some()
            // Every record names the search count, so only a nonzero one matters.
            || memmem::find_iter(text, marks[2])
                .any(|i| text.get(i + marks[2].len()).is_some_and(|b| (b'1'..=b'9').contains(b)))
    };
    if !marked(bytes) {
        return found;
    }
    for line in bytes.split(|byte| *byte == b'\n') {
        if !marked(line) {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let message = &record["message"];
        let usage = &message["usage"];
        let modifiers = Modifiers {
            fast: usage["speed"] == "fast",
            us_only: usage["inference_geo"] == "us",
            web_searches: usage["server_tool_use"]["web_search_requests"]
                .as_u64()
                .unwrap_or(0)
                .try_into()
                .unwrap_or(u32::MAX),
        };
        if modifiers == Modifiers::default() {
            continue;
        }
        if let Some(id) = message["id"].as_str() {
            let key = match record["requestId"].as_str() {
                Some(request) => format!("{id}:{request}"),
                None => format!("message:{id}"),
            };
            found.insert(key, modifiers);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(client: &str, model: &str, provider: &str, timestamp: i64) -> UnifiedMessage {
        let mut message = UnifiedMessage::new(
            client,
            model,
            provider,
            "session",
            timestamp,
            tokscale_core::TokenBreakdown::default(),
            1.0,
        );
        message.cost_source = CostSource::default();
        message.estimate_status = EstimateStatus::CurrentEstimate;
        message
    }

    const FAST: Modifiers = Modifiers {
        fast: true,
        us_only: false,
        web_searches: 0,
    };

    fn cost(mut message: UnifiedMessage, requests: &[(&str, Modifiers)]) -> f64 {
        let requests = requests
            .iter()
            .map(|(key, modifiers)| (key.to_string(), *modifiers))
            .collect();
        apply(std::slice::from_mut(&mut message), &requests);
        message.cost
    }

    /// tokscale's cost is 1.0 at Standard and 2.0 for priority and fast.
    fn tier(model: &str, tier: &str, timestamp: i64) -> f64 {
        let mut message = message("codex", model, "openai", timestamp);
        message.service_tier = Some(tier.to_string().into());
        if matches!(tier, "priority" | "fast") {
            message.cost = 2.0;
        }
        cost(message, &[])
    }

    #[test]
    fn openai_tiers_follow_the_published_multipliers() {
        assert_eq!(tier("gpt-5.5", "priority", 0), 2.5);
        assert_eq!(tier("gpt-6.1-sol", "priority", 0), 2.0);
        assert_eq!(tier("gpt-6.1-sol", "flex", 0), 0.5);
        assert_eq!(tier("gpt-6.2-sol", "flex", 0), 1.0);
        assert_eq!(tier("gpt-6.1-sol", "default", 0), 1.0);
        assert_eq!(tier("gpt-6-astra", "ultrafast", 0), 6.0);
        assert_eq!(tier("gpt-6.1-sol", "ultrafast", 0), 6.0);
        assert_eq!(tier("gpt-6-luna", "ultrafast", 0), 1.0);
        for model in ["gpt-6.2-sol", "gpt-6.2-astra"] {
            assert_eq!(
                tier(model, "ultrafast", GPT_6_2_ULTRAFAST_PROMOTION_END - 1),
                3.0
            );
            assert_eq!(
                tier(model, "ultrafast", GPT_6_2_ULTRAFAST_PROMOTION_END),
                6.0
            );
        }
    }

    #[test]
    fn the_dates_are_the_published_ones() {
        let millis = |text: &str| {
            chrono::DateTime::parse_from_rfc3339(text)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(AUTO_REVIEW_FREE_SINCE, millis("2026-10-06T00:00:00Z"));
        assert_eq!(
            CLAUDE_CODE_FAST_DISCOUNT_END,
            millis("2026-02-17T00:00:00-08:00")
        );
        assert_eq!(OPUS_4_6_FAST_LONG_END, millis("2026-02-27T00:00:00Z"));
        assert_eq!(
            GPT_6_2_ULTRAFAST_PROMOTION_END,
            millis("2027-03-01T00:00:00-08:00")
        );
    }

    #[test]
    fn dated_prices_replace_tokscales_and_take_the_tier() {
        // 2026-09-01, inside Sol's promotion: $4 per million input tokens.
        let mut sol = message("codex", "gpt-5.6-sol", "openai", 1_788_220_800_000);
        sol.tokens.input = 100_000;
        sol.cost = 123.0;
        sol.estimate_status = EstimateStatus::Unpriced;
        sol.service_tier = Some("fast".to_string().into());
        apply(std::slice::from_mut(&mut sol), &HashMap::new());
        assert!((sol.cost - 0.8).abs() < 1e-9);
        assert_eq!(sol.estimate_status, EstimateStatus::CurrentEstimate);
    }

    /// `apply` divides out the 2x that tokscale charges, and multiplies flex itself. If a newer
    /// tokscale-core prices tiers differently, this fails and the rules need to change with it.
    #[test]
    fn tokscale_still_charges_tiers_as_assumed() {
        let pricing = tokscale_core::pricing::PricingService::new(
            std::collections::HashMap::from([(
                "gpt-5.5".to_string(),
                tokscale_core::pricing::ModelPricing {
                    input_cost_per_token: Some(1e-6),
                    ..Default::default()
                },
            )]),
            Default::default(),
        );
        let tokens = tokscale_core::TokenBreakdown {
            input: 1_000_000,
            ..Default::default()
        };
        for (tier, expected) in [("priority", 2.0), ("flex", 1.0), ("ultrafast", 1.0)] {
            let (cost, _) = tokscale_core::calculate_cost_detailed_with_service_tier(
                &pricing,
                "gpt-5.5",
                Some("openai"),
                &tokens,
                Some(tier),
            );
            assert!((cost - expected).abs() < 1e-9, "{tier}: {cost}");
        }
    }

    #[test]
    fn auto_review_is_free_from_its_announcement() {
        let at = |timestamp| message("codex", "codex-auto-review", "openai", timestamp);
        assert_eq!(cost(at(AUTO_REVIEW_FREE_SINCE), &[]), 0.0);
        assert_eq!(cost(at(AUTO_REVIEW_FREE_SINCE - 1), &[]), 1.0);
        let mut unpriced = at(AUTO_REVIEW_FREE_SINCE);
        unpriced.estimate_status = EstimateStatus::Unpriced;
        apply(std::slice::from_mut(&mut unpriced), &HashMap::new());
        assert_eq!(unpriced.estimate_status, EstimateStatus::CurrentEstimate);
    }

    #[test]
    fn a_custom_price_stands_over_the_dated_one() {
        let custom = CustomPricing::load_from_str(
            r#"{"models":{"claude-sonnet-5-5":{"input_cost_per_million_tokens":9}}}"#,
            Path::new("custom-pricing.json"),
        );
        let mut rows = [keyed("claude-sonnet-5-5", 0)];
        rows[0].tokens.input = 1_000_000;
        apply_over(&mut rows, &HashMap::new(), &custom);
        assert_eq!(rows[0].cost, 1.0);
    }

    #[test]
    fn only_keyed_claude_messages_need_the_log_scan() {
        let mut codex = message("codex", "gpt-5.5", "openai", 0);
        codex.dedup_key = Some("other".into());
        codex.service_tier = Some("priority".to_string().into());
        let mut rows = [codex, message("claude", "claude-opus-4-7", "anthropic", 0)];
        apply_with_logs(&mut rows, || panic!("no Claude key to match"));
        assert_eq!(rows[0].cost, 1.25);
        let mut keyed = message("claude", "claude-opus-4-7", "anthropic", 0);
        keyed.dedup_key = Some("msg:req".into());
        apply_with_logs(std::slice::from_mut(&mut keyed), || {
            HashMap::from([("msg:req".to_string(), FAST)])
        });
        assert_eq!(keyed.cost, 6.0);
    }

    fn keyed(model: &str, timestamp: i64) -> UnifiedMessage {
        let mut message = message("claude", model, "anthropic", timestamp);
        message.dedup_key = Some("msg:req".into());
        message
    }

    #[test]
    fn claude_fast_requests_cost_the_fast_rate() {
        let fast = [("msg:req", FAST)];
        assert_eq!(cost(keyed("claude-opus-5-6", 0), &fast), 2.0);
        assert_eq!(cost(keyed("claude-opus-5-5", 0), &fast), 2.0);
        assert_eq!(cost(keyed("claude-opus-4-7", 0), &fast), 6.0);
        assert_eq!(
            cost(keyed("claude-opus-5-5", 0), &[("other:req", FAST)]),
            1.0
        );
        let mut unknown = keyed("claude-opus-4-5", 0);
        apply(
            std::slice::from_mut(&mut unknown),
            &HashMap::from([("msg:req".to_string(), FAST)]),
        );
        assert_eq!(unknown.estimate_status, EstimateStatus::Unpriced);
    }

    #[test]
    fn opus_4_6_fast_mode_had_launch_terms() {
        // 300K input tokens: $1.50 at the short rate.
        let at = |timestamp| {
            let mut message = keyed("claude-opus-4-6", timestamp);
            message.tokens.input = 300_000;
            cost(message, &[("msg:req", FAST)])
        };
        let about = |actual: f64, expected: f64| (actual - expected).abs() < 1e-9;
        assert!(about(
            at(CLAUDE_CODE_FAST_DISCOUNT_END - 1),
            3.0 * 6.0 * 0.5
        ));
        assert!(about(at(CLAUDE_CODE_FAST_DISCOUNT_END), 3.0 * 6.0));
        assert!(about(at(OPUS_4_6_FAST_LONG_END), 1.5 * 6.0));
    }

    #[test]
    fn us_only_inference_and_web_searches_cost_extra() {
        let modifiers = Modifiers {
            fast: false,
            us_only: true,
            web_searches: 3,
        };
        let actual = cost(keyed("claude-opus-5-5", 0), &[("msg:req", modifiers)]);
        assert!((actual - 1.13).abs() < 1e-9);
    }

    #[test]
    fn recorded_and_unpriced_costs_are_left_alone() {
        let mut reported = message("codex", "gpt-6-astra", "openai", 0);
        reported.service_tier = Some("ultrafast".to_string().into());
        reported.cost_source = CostSource::ProviderReported;
        assert_eq!(cost(reported, &[]), 1.0);
        let mut unpriced = message("codex", "gpt-6-astra", "openai", 0);
        unpriced.service_tier = Some("ultrafast".to_string().into());
        unpriced.estimate_status = EstimateStatus::Unpriced;
        assert_eq!(cost(unpriced, &[]), 1.0);
    }

    #[test]
    fn modifiers_are_read_from_the_usage_itself() {
        let found = modified_requests(
            br#"{"requestId":"r1","message":{"id":"m1","usage":{"speed":"fast"}}}
{"requestId":"r2","message":{"id":"m2","usage":{"speed":"standard","server_tool_use":{"web_search_requests":0}}}}
{"requestId":"r3","message":{"id":"m3","usage":{},"note":{"speed":"fast"}}}
{"message":{"id":"m4","usage":{"inference_geo":"us","server_tool_use":{"web_search_requests":2}}}}
broken "speed":"fast""#,
        );
        assert_eq!(
            found,
            BTreeMap::from([
                ("m1:r1".to_string(), FAST),
                (
                    "message:m4".to_string(),
                    Modifiers {
                        fast: false,
                        us_only: true,
                        web_searches: 2
                    }
                ),
            ])
        );
    }

    #[test]
    fn a_file_is_searched_again_only_when_it_changed() {
        let folder = std::env::temp_dir().join(format!("fast-requests-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let log = folder.join("a.jsonl");
        let line = |id: &str| {
            format!("{{\"requestId\":\"r\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"speed\":\"fast\"}}}}}}\n")
        };
        std::fs::write(&log, line("m1")).unwrap();
        let files = [log.clone(), folder.join("missing.jsonl")];
        let first = search(&files, &SearchedFiles::new());
        assert_eq!(first.len(), 1);
        assert!(first[&log].requests.keys().eq(["m1:r"]));

        let path = folder.join("cache").join("known.json");
        save(&path, &first).unwrap();
        let mut known: SearchedFiles =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(known == first);
        known.get_mut(&log).unwrap().requests = BTreeMap::from([("kept".into(), FAST)]);
        assert!(search(&files, &known)[&log].requests.keys().eq(["kept"]));

        std::fs::write(&log, line("m1") + &line("m2")).unwrap();
        assert!(search(&files, &known)[&log]
            .requests
            .keys()
            .eq(["m1:r", "m2:r"]));
        assert!(search(&[], &known).is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
