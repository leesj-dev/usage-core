//! List prices by date, for the models whose price has changed. tokscale prices all history at today's
//! rates, so a request of one of these models is priced again here from its tokens. A table holds every
//! period of its model, the current one included, so a price list refresh does not move the past.
//!
//! Where no time of day or zone was announced, a change takes effect at 00:00 UTC. Sources:
//! - <https://developers.openai.com/api/docs/pricing>, archived 2026-07-19, 2026-09-14 and 2026-11-30:
//!   GPT-5.6 Terra and Luna were cut on July 30; Sol was on promotion from August 21 through November 30.
//! - <https://platform.claude.com/docs/en/about-claude/pricing>, archived 2026-03-06, and
//!   <https://platform.claude.com/docs/en/release-notes/overview>: the rates over 200K input tokens ended
//!   March 13 for the 4.6 models and April 30 with the 1M beta of Sonnet 4.5 and 4. Sonnet 5.5 cache reads
//!   were cut on October 7.
//! - <https://ai.google.dev/gemini-api/docs/pricing>, archived 2026-07-31, 2026-08-13 and 2026-09-20, and
//!   <https://ai.google.dev/gemini-api/docs/changelog>. The Flash introductory rate is taken to start on
//!   August 13, when it is first seen. Carbon's introductory cache-read rate was not published; it is
//!   taken to be half, like its other rates.
//! - <https://api-docs.deepseek.com/quick_start/pricing>, archived 2026-05-01, 2026-07-31 and 2026-09-01,
//!   and <https://api-docs.deepseek.com/updates/>.
//! - <https://github.com/NateScarlet/holiday-cn> (MIT), which transcribes the State Council's notices:
//!   the holidays.

use chrono::{Datelike, Timelike, Weekday};
use tokscale_core::TokenBreakdown;

/// Dollars per million tokens.
#[derive(Clone, Copy)]
struct Rates {
    input: f64,
    cache_read: f64,
    write_5m: f64,
    write_1h: f64,
    output: f64,
}

#[derive(Clone, Copy)]
struct Price {
    short: Rates,
    /// The input size above which a whole request costs the second rates.
    long: Option<(i64, Rates)>,
}

const fn rates(input: f64, cache_read: f64, write_5m: f64, write_1h: f64, output: f64) -> Rates {
    Rates {
        input,
        cache_read,
        write_5m,
        write_1h,
        output,
    }
}

/// A price whose cache writes cost the same as other input.
const fn plain(input: f64, cache_read: f64, output: f64) -> Price {
    Price {
        short: rates(input, cache_read, input, input, output),
        long: None,
    }
}

/// OpenAI's list: writes cost 1.25x input, and over 272K input tokens everything but output doubles
/// and output costs 1.5x.
const fn openai(input: f64, cache_read: f64, output: f64) -> Price {
    let write = input * 1.25;
    Price {
        short: rates(input, cache_read, write, write, output),
        long: Some((
            272_000,
            rates(
                input * 2.0,
                cache_read * 2.0,
                write * 2.0,
                write * 2.0,
                output * 1.5,
            ),
        )),
    }
}

/// Anthropic's list: 5-minute writes cost 1.25x input and 1-hour writes 2x.
const fn claude(input: f64, cache_read: f64, output: f64) -> Price {
    Price {
        short: rates(input, cache_read, input * 1.25, input * 2.0, output),
        long: None,
    }
}

/// The same with the former rates over 200K input tokens.
const fn claude_long(input: f64, cache_read: f64, output: f64) -> Price {
    let long = claude(input * 2.0, cache_read * 2.0, output * 1.5);
    Price {
        short: claude(input, cache_read, output).short,
        long: Some((200_000, long.short)),
    }
}

// Milliseconds since 1970; the tests check them against the dates.
const APRIL_26: i64 = 1_777_205_700_000; // 2026-04-26T12:15Z
const JULY_30: i64 = 1_785_369_600_000;
const AUGUST_13: i64 = 1_786_579_200_000;
const AUGUST_21: i64 = 1_787_270_400_000;
/// 2026-08-16T16:00Z, when DeepSeek's peak and off-peak rates began.
const PEAK_PRICING: i64 = 1_786_896_000_000;
const SEPTEMBER_10: i64 = 1_789_012_800_000; // 04:00Z
const OCTOBER_7: i64 = 1_791_331_200_000;
/// 2026-12-01T00:00-08:00, after Sol's and Carbon's promotions.
const DECEMBER_1: i64 = 1_796_112_000_000;
const MARCH_13: i64 = 1_773_360_000_000;
const APRIL_30: i64 = 1_777_507_200_000;
const NEW_YEAR: i64 = 1_798_761_600_000; // 2027-01-01
const JANUARY_12: i64 = 1_799_712_000_000; // 2027-01-12

/// The weekdays China has off from then through 2027, in holiday-cn's 2026 and 2027 data. A later
/// year's holidays count as ordinary days until they are added.
#[rustfmt::skip]
const CHINESE_WEEKDAY_HOLIDAYS: [(i32, u32, u32); 24] = [
    (2026, 9, 25), (2026, 10, 1), (2026, 10, 2), (2026, 10, 5), (2026, 10, 6), (2026, 10, 7),
    (2027, 1, 1), (2027, 2, 5), (2027, 2, 8), (2027, 2, 9), (2027, 2, 10), (2027, 2, 11),
    (2027, 2, 12), (2027, 4, 5), (2027, 5, 3), (2027, 5, 4), (2027, 5, 5), (2027, 6, 9),
    (2027, 9, 15), (2027, 10, 1), (2027, 10, 4), (2027, 10, 5), (2027, 10, 6), (2027, 10, 7),
];

fn deepseek_peak_hour(timestamp: i64) -> bool {
    chrono::DateTime::from_timestamp_millis(timestamp).is_some_and(|time| {
        matches!(time.hour(), 1..=3 | 6..=9)
            && !matches!(time.weekday(), Weekday::Sat | Weekday::Sun)
            // Both windows fall on the same date in China (UTC+8).
            && !CHINESE_WEEKDAY_HOLIDAYS.contains(&(time.year(), time.month(), time.day()))
    })
}

fn deepseek(model: &str, at: i64) -> Option<Price> {
    let by_hour = |peak: [f64; 3]| {
        let share = if deepseek_peak_hour(at) { 1.0 } else { 0.5 };
        plain(peak[0] * share, peak[1] * share, peak[2] * share)
    };
    Some(match model {
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp" => match at {
            _ if at < APRIL_26 => plain(0.14, 0.028, 0.28),
            _ if at < PEAK_PRICING => plain(0.14, 0.0028, 0.28),
            _ if at < SEPTEMBER_10 => by_hour([0.44, 0.014, 1.32]),
            _ => by_hour([0.30, 0.006, 1.20]),
        },
        "deepseek-v4-pro" => match at {
            _ if at < APRIL_26 => plain(0.435, 0.03625, 0.87),
            _ if at < PEAK_PRICING => plain(0.435, 0.003625, 0.87),
            _ => by_hour([1.32, 0.044, 3.96]),
        },
        _ => return None,
    })
}

/// Whether `model` is `base` or one of the names a client gives its variants, such as
/// `gemini-3.8-flash-tiered-high`.
fn variant_of(model: &str, base: &str) -> bool {
    model.strip_prefix(base).is_some_and(|rest| {
        rest.is_empty()
            || rest.strip_prefix('-').is_some_and(|rest| {
                rest.split('-').all(|part| {
                    matches!(
                        part,
                        "a" | "k" | "n" | "tiered" | "minimal" | "low" | "medium" | "high"
                    )
                })
            })
    })
}

fn gemini(model: &str, at: i64) -> Option<Price> {
    let is = |base| variant_of(model, base);
    // Gemini 4 charges 1.25x input for cache writes from January 12, 2027.
    let v4 = |input: f64, cache_read: f64, output: f64| {
        let mut price = plain(input, cache_read, output);
        if at >= JANUARY_12 {
            price.short.write_5m = input * 1.25;
            price.short.write_1h = input * 1.25;
        }
        price
    };
    Some(
        if is("gemini-3.6-flash") || is("gemini-3.7-flash") || is("gemini-3.8-flash") {
            if (AUGUST_13..NEW_YEAR).contains(&at) {
                plain(0.75, 0.075, 3.75)
            } else {
                plain(1.50, 0.15, 7.50)
            }
        } else if is("gemini-4-hydrogen") || is("gemini-4-helium") || is("gemini-helium") {
            v4(1.50, 0.075, 7.50)
        } else if is("gemini-4-neon") {
            v4(3.00, 0.15, 15.00)
        } else if is("gemini-4-carbon") {
            if at < DECEMBER_1 {
                v4(2.00, 0.10, 10.00)
            } else {
                v4(4.00, 0.20, 20.00)
            }
        } else {
            return None;
        },
    )
}

/// `claude-sonnet-4-5-20250929` and `claude-opus-4-6-thinking` are priced as their model.
pub(crate) fn claude_model(model: &str) -> &str {
    let model = model.strip_suffix("-thinking").unwrap_or(model);
    match model.rsplit_once('-') {
        Some((name, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => model,
    }
}

fn anthropic(model: &str, at: i64) -> Option<Price> {
    Some(match claude_model(model) {
        "claude-opus-4-6" if at < MARCH_13 => claude_long(5.0, 0.50, 25.0),
        "claude-opus-4-6" => claude(5.0, 0.50, 25.0),
        "claude-sonnet-4-6" if at < MARCH_13 => claude_long(3.0, 0.30, 15.0),
        "claude-sonnet-4-5" | "claude-sonnet-4" if at < APRIL_30 => claude_long(3.0, 0.30, 15.0),
        "claude-sonnet-4-6" | "claude-sonnet-4-5" | "claude-sonnet-4" => claude(3.0, 0.30, 15.0),
        "claude-sonnet-5-5" if at < OCTOBER_7 => claude(2.0, 0.20, 10.0),
        "claude-sonnet-5-5" => claude(2.0, 0.10, 10.0),
        _ => return None,
    })
}

fn gpt(model: &str, at: i64) -> Option<Price> {
    Some(match model {
        "gpt-5.6-sol" if (AUGUST_21..DECEMBER_1).contains(&at) => openai(4.0, 0.40, 20.0),
        "gpt-5.6-sol" => openai(5.0, 0.50, 30.0),
        "gpt-5.6-terra" if at < JULY_30 => openai(2.50, 0.25, 15.0),
        "gpt-5.6-terra" => openai(2.0, 0.20, 12.0),
        "gpt-5.6-luna" if at < JULY_30 => openai(1.0, 0.10, 6.0),
        "gpt-5.6-luna" => openai(0.20, 0.02, 1.20),
        _ => return None,
    })
}

/// The dollars these tokens cost on the provider's own API at the Standard rate of the time, or `None`
/// for a model or host this file does not cover. `single` is false for a row that sums several requests,
/// whose size says nothing about any one of them; `long` is false where long requests cost no extra.
pub(crate) fn cost(
    provider: &str,
    model: &str,
    at: i64,
    tokens: &TokenBreakdown,
    single: bool,
    long: bool,
) -> Option<f64> {
    let price = match provider {
        "openai" | "openai-codex" => gpt(model, at),
        "anthropic" => anthropic(model, at),
        "google" => gemini(model, at),
        "deepseek" | "deepseek-account" | "deepseek-official" => deepseek(model, at),
        _ => None,
    }?;
    let input = tokens.input.max(0);
    let cache_read = tokens.cache_read.max(0);
    let cache_write = tokens.cache_write.max(0);
    let write_1h = tokens.cache_write_1h.clamp(0, cache_write);
    let size = input.saturating_add(cache_read).saturating_add(cache_write);
    let rates = match price.long {
        Some((above, rates)) if long && single && size > above => rates,
        _ => price.short,
    };
    let output = tokens.output.max(0).saturating_add(tokens.reasoning.max(0));
    Some(
        (input as f64 * rates.input
            + cache_read as f64 * rates.cache_read
            + (cache_write - write_1h) as f64 * rates.write_5m
            + write_1h as f64 * rates.write_1h
            + output as f64 * rates.output)
            / 1e6,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(text: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(text)
            .unwrap()
            .timestamp_millis()
    }

    /// The cost of one million tokens each of input, cache reads and output.
    fn million(provider: &str, model: &str, at: &str) -> f64 {
        let tokens = TokenBreakdown {
            input: 1_000_000,
            cache_read: 1_000_000,
            output: 1_000_000,
            ..Default::default()
        };
        cost(provider, model, millis(at), &tokens, false, true).unwrap()
    }

    fn check(provider: &str, model: &str, at: &str, rates: [f64; 3]) {
        let actual = million(provider, model, at);
        let expected: f64 = rates.iter().sum();
        assert!(
            (actual - expected).abs() < 1e-9,
            "{model} at {at}: {actual} != {expected}"
        );
    }

    #[test]
    fn the_dates_are_the_published_ones() {
        for (constant, text) in [
            (APRIL_26, "2026-04-26T12:15:00Z"),
            (MARCH_13, "2026-03-13T00:00:00Z"),
            (APRIL_30, "2026-04-30T00:00:00Z"),
            (JULY_30, "2026-07-30T00:00:00Z"),
            (AUGUST_13, "2026-08-13T00:00:00Z"),
            (PEAK_PRICING, "2026-08-16T16:00:00Z"),
            (AUGUST_21, "2026-08-21T00:00:00Z"),
            (SEPTEMBER_10, "2026-09-10T04:00:00Z"),
            (OCTOBER_7, "2026-10-07T00:00:00Z"),
            (DECEMBER_1, "2026-12-01T00:00:00-08:00"),
            (NEW_YEAR, "2027-01-01T00:00:00Z"),
            (JANUARY_12, "2027-01-12T00:00:00Z"),
        ] {
            assert_eq!(constant, millis(text), "{text}");
        }
    }

    #[test]
    fn prices_change_on_their_dates() {
        let sol = |at, rates| check("openai", "gpt-5.6-sol", at, rates);
        sol("2026-08-20T23:59:59Z", [5.0, 0.5, 30.0]);
        sol("2026-08-21T00:00:00Z", [4.0, 0.4, 20.0]);
        sol("2026-12-01T07:59:59Z", [4.0, 0.4, 20.0]);
        sol("2026-12-01T08:00:00Z", [5.0, 0.5, 30.0]);
        check(
            "openai",
            "gpt-5.6-terra",
            "2026-07-29T00:00:00Z",
            [2.5, 0.25, 15.0],
        );
        check(
            "openai",
            "gpt-5.6-terra",
            "2026-07-30T00:00:00Z",
            [2.0, 0.2, 12.0],
        );
        check(
            "openai",
            "gpt-5.6-luna",
            "2026-07-29T00:00:00Z",
            [1.0, 0.1, 6.0],
        );
        check(
            "openai",
            "gpt-5.6-luna",
            "2026-07-30T00:00:00Z",
            [0.2, 0.02, 1.2],
        );
        let sonnet = |at, rates| check("anthropic", "claude-sonnet-5-5", at, rates);
        sonnet("2026-10-06T23:59:59Z", [2.0, 0.2, 10.0]);
        sonnet("2026-10-07T00:00:00Z", [2.0, 0.1, 10.0]);
        for model in ["gemini-3.6-flash", "gemini-3.7-flash", "gemini-3.8-flash-n"] {
            check("google", model, "2026-08-12T00:00:00Z", [1.5, 0.15, 7.5]);
            check("google", model, "2026-12-31T23:59:59Z", [0.75, 0.075, 3.75]);
            check("google", model, "2027-01-01T00:00:00Z", [1.5, 0.15, 7.5]);
        }
        check(
            "google",
            "gemini-4-carbon",
            "2026-11-30T00:00:00Z",
            [2.0, 0.1, 10.0],
        );
        check(
            "google",
            "gemini-4-carbon",
            "2026-12-02T00:00:00Z",
            [4.0, 0.2, 20.0],
        );
        check(
            "google",
            "gemini-4-neon",
            "2026-11-24T00:00:00Z",
            [3.0, 0.15, 15.0],
        );
        check(
            "google",
            "gemini-4-hydrogen-tiered-high",
            "2026-11-24T00:00:00Z",
            [1.5, 0.075, 7.5],
        );
    }

    #[test]
    fn names_seen_in_local_history_are_covered() {
        check(
            "google",
            "gemini-4-helium",
            "2026-12-25T00:00:00Z",
            [1.5, 0.075, 7.5],
        );
        check(
            "openai-codex",
            "gpt-5.6-sol",
            "2026-09-01T00:00:00Z",
            [4.0, 0.4, 20.0],
        );
    }

    #[test]
    fn deepseek_follows_the_period_and_the_hour() {
        let flash = |at: &str, rates| check("deepseek", "deepseek-v4-flash", at, rates);
        flash("2026-04-25T00:00:00Z", [0.14, 0.028, 0.28]);
        flash("2026-08-16T15:59:59Z", [0.14, 0.0028, 0.28]);
        // Sunday evening is off-peak.
        flash("2026-08-16T16:00:00Z", [0.22, 0.007, 0.66]);
        flash("2026-09-01T02:00:00Z", [0.44, 0.014, 1.32]);
        flash("2026-09-10T06:00:00Z", [0.30, 0.006, 1.2]);
        // Tuesday, November 24, 2026. Peak is 01:00-04:00 and 06:00-10:00 UTC.
        for peak in ["01:00:00", "03:59:59", "06:00:00", "09:59:59"] {
            flash(&format!("2026-11-24T{peak}Z"), [0.30, 0.006, 1.2]);
        }
        for off in ["00:59:59", "04:00:00", "05:59:59", "10:00:00", "23:00:00"] {
            flash(&format!("2026-11-24T{off}Z"), [0.15, 0.003, 0.6]);
        }
        // A Saturday, weekdays off, and a Saturday China works to make up for a holiday.
        for day in [
            "2026-11-28",
            "2026-09-25",
            "2026-10-07",
            "2027-02-12",
            "2026-10-10",
        ] {
            flash(&format!("{day}T02:00:00Z"), [0.15, 0.003, 0.6]);
        }
        flash("2026-10-08T02:00:00Z", [0.30, 0.006, 1.2]);
        check(
            "deepseek",
            "deepseek-v4-pro",
            "2026-11-24T12:00:00Z",
            [0.66, 0.022, 1.98],
        );
        check(
            "deepseek",
            "deepseek-v4-pro",
            "2026-07-01T00:00:00Z",
            [0.435, 0.003625, 0.87],
        );
    }

    #[test]
    fn long_requests_cost_more_while_their_rate_lasted() {
        let tokens = TokenBreakdown {
            input: 300_000,
            output: 1_000_000,
            ..Default::default()
        };
        let at = |date, single, long| {
            cost(
                "anthropic",
                "claude-opus-4-6-thinking",
                millis(date),
                &tokens,
                single,
                long,
            )
            .unwrap()
        };
        let (before, after) = ("2026-03-12T00:00:00Z", "2026-03-13T00:00:00Z");
        assert!((at(before, true, true) - (3.0 + 37.5)).abs() < 1e-9);
        assert!((at(before, false, true) - (1.5 + 25.0)).abs() < 1e-9);
        assert!((at(before, true, false) - (1.5 + 25.0)).abs() < 1e-9);
        assert!((at(after, true, true) - (1.5 + 25.0)).abs() < 1e-9);
    }

    #[test]
    fn only_first_party_hosts_and_listed_models_are_priced() {
        let tokens = TokenBreakdown::default();
        assert!(cost("github-copilot", "claude-opus-4-6", 0, &tokens, true, true).is_none());
        assert!(cost("openrouter", "gpt-5.6-sol", 0, &tokens, true, true).is_none());
        assert!(cost("google", "gemini-3.8-flash-lite", 0, &tokens, true, true).is_none());
        assert!(cost("openai", "gpt-6-sol", 0, &tokens, true, true).is_none());
        assert_eq!(
            claude_model("claude-sonnet-4-5-20250929"),
            "claude-sonnet-4-5"
        );
    }
}
