//! What a model's tokens cost, from the dated list in `app/resources/model-prices.json`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use laravel::ai::Usage;
use serde::Deserialize;

static LIST: LazyLock<List> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../resources/model-prices.json")).expect("the price list is valid")
});

#[derive(Deserialize)]
struct List {
    checked_on: String,
    models: BTreeMap<String, Vec<Price>>,
}

/// In dollars per million tokens.
#[derive(Clone, Copy, Debug, Deserialize)]
struct Rates {
    input: f64,
    /// Missing when the provider names no price for it.
    cached_input: Option<f64>,
    cache_write: Option<f64>,
    output: f64,
}

#[derive(Debug, Deserialize)]
struct Price {
    /// The first day it no longer holds.
    until: Option<String>,
    #[serde(flatten)]
    rates: Rates,
    over: Option<Over>,
}

/// The prices of a request with more input than this.
#[derive(Debug, Deserialize)]
struct Over {
    tokens: u64,
    #[serde(flatten)]
    rates: Rates,
}

/// The day someone last compared the list with what the providers say.
pub fn checked_on() -> &'static str {
    &LIST.checked_on
}

/// `day` is like `2026-12-27`.
fn price(model: &str, day: &str) -> Option<&'static Price> {
    LIST.models
        .get(model)
        .or_else(|| LIST.models.get(without_date(model)?))?
        .iter()
        .find(|price| price.until.as_deref().is_none_or(|until| day < until))
}

/// Providers date some names, such as `claude-haiku-4-5-20251001` and `gpt-4.1-2025-04-14`.
fn without_date(model: &str) -> Option<&str> {
    let is_date = |date: &str| {
        date.starts_with("20")
            && date.chars().filter(char::is_ascii_digit).count() == 8
            && date.chars().all(|letter| letter.is_ascii_digit() || letter == '-')
    };

    [9, 11].iter().find_map(|length| {
        let (name, date) = model.split_at_checked(model.len().checked_sub(*length)?)?;
        date.strip_prefix('-').filter(|date| is_date(date)).map(|_| name)
    })
}

pub fn is_known(model: &str, day: &str) -> bool {
    price(model, day).is_some()
}

/// What one request cost, in billionths of a dollar, or `None` when nobody knows.
pub fn cost(model: &str, usage: &Usage, day: &str) -> Option<i64> {
    let price = price(model, day)?;
    let rates = match &price.over {
        Some(over) if usage.input_tokens > over.tokens => over.rates,
        _ => price.rates,
    };
    let of = |tokens: u64, rate: Option<f64>| match (tokens, rate) {
        (0, _) => Some(0.0),
        // Dollars per million tokens are thousands of billionths per token...
        #[allow(clippy::cast_precision_loss)]
        (tokens, Some(rate)) => Some(tokens as f64 * rate * 1_000.0),
        (_, None) => None,
    };
    let total = of(usage.uncached_input_tokens(), Some(rates.input))?
        + of(usage.cache_read_input_tokens.unwrap_or(0), rates.cached_input)?
        + of(usage.cache_write_input_tokens.unwrap_or(0), rates.cache_write)?
        + of(usage.output_tokens, Some(rates.output))?;

    #[allow(clippy::cast_possible_truncation)]
    Some(total.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: &str = "2026-12-27";

    fn usage(input: u64, output: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            ..Usage::default()
        }
    }

    #[test]
    fn a_request_costs_what_its_provider_says() {
        // The example on Anthropic's price page: $0.20 and $0.30...
        assert_eq!(cost("claude-opus-5-6", &usage(50_000, 15_000), DAY), Some(500_000_000));
        // And with 40,000 of the tokens from the cache: $0.04, $0.008 and $0.30...
        let cached = Usage {
            cache_read_input_tokens: Some(40_000),
            ..usage(50_000, 15_000)
        };
        assert_eq!(cost("claude-opus-5-6", &cached, DAY), Some(348_000_000));
    }

    #[test]
    fn a_long_request_costs_more_as_a_whole() {
        assert_eq!(cost("claude-haiku-5-5", &usage(100_000, 0), DAY), Some(10_000_000));
        assert_eq!(cost("claude-haiku-5-5", &usage(100_001, 0), DAY), Some(50_000_500));
    }

    #[test]
    fn prices_change_on_their_day() {
        let price = |day| cost("gemini-3.8-flash", &usage(1_000_000, 0), day);
        assert_eq!(price("2026-12-31"), Some(750_000_000));
        assert_eq!(price("2027-01-01"), Some(1_500_000_000));
        assert!(is_known("gemini-4-neon", "2027-01-11") && !is_known("gemini-4-neon", "2027-01-12"));
    }

    #[test]
    fn dated_names_are_the_same_model() {
        assert!(is_known("claude-haiku-4-5-20251001", DAY) && is_known("gpt-4.1-2025-04-14", DAY));
        for unknown in ["gpt-4", "claude-opus-5-6-fast", "gpt-6-luna-healthcare", "", "ü"] {
            assert!(!is_known(unknown, DAY), "{unknown}");
        }
    }

    #[test]
    fn what_has_no_price_is_unknown() {
        let cached = Usage {
            cache_read_input_tokens: Some(1),
            ..usage(10, 1)
        };
        assert_eq!(cost("gpt-5.5-pro", &cached, DAY), None);
        assert_eq!(cost("made-up", &usage(10, 1), DAY), None);
        assert!(checked_on() >= DAY);
    }
}
