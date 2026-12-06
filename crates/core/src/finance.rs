//! Finance pack operations: ticker metadata, opt-in pinned quotes, and number formatting.
//!
//! Quote lookup never runs by default. It needs the finance pack enabled, an
//! explicit `quote_provider = "command"` with an executable, and
//! `allow_network = true`. Resolved values carry source and observation time
//! and are pinned into paste plans, so replaying a plan reuses the pinned value
//! instead of looking it up again.

use crate::config::Config;
use crate::history::{ClaimProvider, ClaimStatus, MetadataClaim};
use crate::modifiers::{ExternalResolver, ResolvedValue};
use crate::packs;
use crate::providers::{
    run_json_command, MetadataProvider, ProviderInput, ProviderLimits, ProviderOutput,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Resolver ID registered as `provider.finance.quote`.
pub const QUOTE_RESOLVER: &str = "finance.quote";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Ticker detector producing `finance.ticker` claims with explicit exchange ambiguity.
#[derive(Clone, Copy, Debug, Default)]
pub struct TickerProvider;

const EXCHANGES: &[&str] = &["NASDAQ", "NYSE", "AMEX", "ARCA", "LSE", "TSX", "OTC"];

impl MetadataProvider for TickerProvider {
    fn id(&self) -> &str {
        "finance.ticker"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn provide(&self, input: &ProviderInput<'_>) -> ProviderOutput {
        let mut out = ProviderOutput::default();
        let text = input.text.trim();
        let start = input.text.len() - input.text.trim_start().len();
        let symbol_ok = |symbol: &str| {
            (1..=5).contains(&symbol.len()) && symbol.bytes().all(|b| b.is_ascii_uppercase())
        };
        let (symbol, exchange, form, confidence) =
            if let Some((exchange, symbol)) = text.split_once(':') {
                let (exchange, symbol) = (exchange.trim(), symbol.trim());
                if !EXCHANGES.contains(&exchange) || !symbol_ok(symbol) {
                    return out;
                }
                (symbol, Some(exchange), "qualified", 0.95)
            } else if let Some(symbol) = text.strip_prefix('$') {
                if !symbol_ok(symbol) {
                    return out;
                }
                (symbol, None, "cashtag", 0.9)
            } else if symbol_ok(text) {
                (text, None, "bare", 0.6)
            } else {
                return out;
            };
        out.claims.push(MetadataClaim {
            key: "finance.ticker".to_owned(),
            value: json!({
                "symbol": symbol,
                "exchange": exchange,
                "exchange_ambiguous": exchange.is_none(),
                "form": form,
                "range": {"representation": "text/plain", "start": start, "end": start + text.len()},
                "input_digest": input.input_digest,
            }),
            confidence: Some(confidence),
            provider: ClaimProvider {
                id: self.id().to_owned(),
                version: self.version().to_owned(),
            },
            observed_at_ms: now_ms(),
            status: ClaimStatus::Current,
        });
        out
    }
}

/// One quote as returned by a quote source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Quote {
    /// Price as decimal text, kept exact.
    pub price: String,
    /// ISO currency code.
    pub currency: String,
    /// Attribution for the data.
    pub source: String,
}

/// A configured place to look quotes up.
pub trait QuoteSource {
    /// Look up `symbol`.
    fn fetch(&self, symbol: &str) -> Result<Quote, String>;
}

/// Explicit executable quote source: `{"symbol"}` on stdin, one JSON quote on stdout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandQuoteSource {
    /// Executable path or name.
    pub program: String,
    /// Arguments, passed without a shell.
    pub args: Vec<String>,
    /// Time limit.
    pub timeout: Duration,
}

impl QuoteSource for CommandQuoteSource {
    fn fetch(&self, symbol: &str) -> Result<Quote, String> {
        let limits = ProviderLimits {
            timeout: self.timeout,
            ..ProviderLimits::default()
        };
        let value = run_json_command(
            &self.program,
            &self.args,
            &json!({"symbol": symbol}),
            None,
            limits,
        )
        .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;
        let price = match &value["price"] {
            Value::String(price) => price.clone(),
            Value::Number(price) => price.to_string(),
            _ => return Err("quote output needs a price".to_owned()),
        };
        let currency = value["currency"]
            .as_str()
            .ok_or("quote output needs a currency")?;
        let source = value["source"]
            .as_str()
            .filter(|source| !source.is_empty())
            .ok_or("quote output needs a source attribution")?;
        Ok(Quote {
            price,
            currency: currency.to_owned(),
            source: source.to_owned(),
        })
    }
}

/// Quote resolver with a refresh-bounded cache; plugs into modifier preview plans.
pub struct QuoteResolver<S> {
    source: S,
    refresh_ms: u64,
    clock: fn() -> u64,
    cache: RefCell<BTreeMap<String, ResolvedValue>>,
}

impl<S: QuoteSource> QuoteResolver<S> {
    /// Resolver over `source`, reusing values younger than `refresh_ms`.
    pub fn new(source: S, refresh_ms: u64) -> Self {
        Self {
            source,
            refresh_ms,
            clock: now_ms,
            cache: RefCell::new(BTreeMap::new()),
        }
    }

    /// Replace the clock used for observation times and cache age.
    #[must_use]
    pub fn with_clock(mut self, clock: fn() -> u64) -> Self {
        self.clock = clock;
        self
    }

    /// The wrapped source.
    pub const fn source(&self) -> &S {
        &self.source
    }
}

impl<S: QuoteSource> ExternalResolver for QuoteResolver<S> {
    fn id(&self) -> &str {
        QUOTE_RESOLVER
    }

    fn version(&self) -> &str {
        "1"
    }

    fn safe_preview(&self) -> bool {
        false
    }

    fn resolve(&self, key: &str) -> Result<ResolvedValue, String> {
        let now = (self.clock)();
        if let Some(cached) = self.cache.borrow().get(key) {
            if self.refresh_ms > 0 && now.saturating_sub(cached.observed_at_ms) < self.refresh_ms {
                return Ok(cached.clone());
            }
        }
        if key.is_empty() {
            return Err("no ticker symbol to quote".to_owned());
        }
        let quote = self.source.fetch(key)?;
        let value = ResolvedValue {
            resolver: QUOTE_RESOLVER.to_owned(),
            version: "1".to_owned(),
            key: key.to_owned(),
            value: json!({"price": quote.price, "currency": quote.currency}),
            source: quote.source,
            observed_at_ms: now,
        };
        self.cache
            .borrow_mut()
            .insert(key.to_owned(), value.clone());
        Ok(value)
    }
}

/// Why no quote resolver is configured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuoteOff {
    /// The finance pack or its quote members are off.
    PackDisabled,
    /// `quote_provider` is `none`.
    NoProvider,
    /// `allow_network` is false.
    NetworkNotAllowed,
    /// `quote_command` is empty.
    NoCommand,
}

/// The configured quote resolver, or why there is none. Off by default.
pub fn configured_quote_resolver(
    config: &Config,
) -> Result<QuoteResolver<CommandQuoteSource>, QuoteOff> {
    let pack = packs::manifest("finance").ok_or(QuoteOff::PackDisabled)?;
    if !packs::member_active(config, pack, "provider.finance.quote")
        || !packs::member_active(config, pack, "modifier.finance.quote")
    {
        return Err(QuoteOff::PackDisabled);
    }
    let values = packs::settings(config, pack);
    if values["quote_provider"] != "command" {
        return Err(QuoteOff::NoProvider);
    }
    if values["allow_network"] != true {
        return Err(QuoteOff::NetworkNotAllowed);
    }
    let mut argv = values["quote_command"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into_iter();
    let program = argv.next().ok_or(QuoteOff::NoCommand)?;
    let timeout = Duration::from_millis(values["quote_timeout_ms"].as_u64().unwrap_or(2000));
    let refresh = values["quote_refresh_ms"].as_u64().unwrap_or(60_000);
    Ok(QuoteResolver::new(
        CommandQuoteSource {
            program,
            args: argv.collect(),
            timeout,
        },
        refresh,
    ))
}

/// Format a plain decimal number with configured decimals, grouping, and symbol.
///
/// Returns `None` unless the whole text is one plain number (`-1234.5`);
/// already-grouped or locale-formatted numbers are left to the caller.
#[must_use]
pub fn format_number(text: &str, decimals: usize, grouping: bool, symbol: &str) -> Option<String> {
    let trimmed = text.trim();
    let plain = trimmed
        .strip_prefix('-')
        .unwrap_or(trimmed)
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.')
        && trimmed.chars().any(|c| c.is_ascii_digit())
        && trimmed.matches('.').count() <= 1;
    if !plain {
        return None;
    }
    let value: f64 = trimmed.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let fixed = format!("{:.*}", decimals, value.abs());
    let (int, frac) = fixed
        .split_once('.')
        .map_or((fixed.as_str(), None), |(i, f)| (i, Some(f)));
    let mut grouped = String::with_capacity(int.len() + int.len() / 3);
    for (index, digit) in int.chars().enumerate() {
        if grouping && index > 0 && (int.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if value < 0.0 && fixed.chars().any(|c| c != '0' && c != '.') {
        "-"
    } else {
        ""
    };
    let lead = &text[..text.len() - text.trim_start().len()];
    let tail = &text[text.trim_end().len()..];
    Some(match frac {
        Some(frac) => format!("{lead}{sign}{symbol}{grouped}.{frac}{tail}"),
        None => format!("{lead}{sign}{symbol}{grouped}{tail}"),
    })
}

/// Apply `finance.number_format` under `config`; `None` for other names.
#[must_use]
pub fn apply_transform(config: &Config, name: &str, text: &str) -> Option<String> {
    let canonical = name
        .strip_prefix("transform.")
        .unwrap_or(name)
        .to_ascii_lowercase()
        .replace('-', "_");
    if canonical != "finance.number_format" {
        return None;
    }
    if !packs::operation_enabled(config, "transform.finance.number_format") {
        return Some(text.to_owned());
    }
    let values = packs::pack_settings(config, "finance");
    let decimals = values["decimals"]
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(2);
    let grouping = values["grouping"].as_bool().unwrap_or(true);
    let symbol = values["currency_symbol"].as_str().unwrap_or("");
    Some(format_number(text, decimals, grouping, symbol).unwrap_or_else(|| text.to_owned()))
}
