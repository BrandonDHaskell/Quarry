//! The model server's own counters, from its Prometheus `/metrics` page:
//! whether it ran out of cache space (preemptions), how full the cache is,
//! and how many requests are running or waiting.
//!
//! Every counter covers the whole server, not one request: with several
//! agents sharing the server, a run's count includes the others'.

use std::time::Duration;

/// The page is about 64 KB; anything far larger isn't vLLM's.
const MAX_PAGE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct ServerMetrics {
    /// Requests pushed out of the cache to make room, since the server
    /// started. A request preempted is recomputed later, which costs time.
    pub preemptions: u64,
    /// How full the cache is now, 0 to 1.
    pub kv_cache_usage: f64,
    pub requests_running: u64,
    pub requests_waiting: u64,
}

/// Reads the counters from the text of a `/metrics` page. Values with
/// several label sets (one per engine) are added up, except cache use,
/// which takes the fullest. `None` if the page has no preemption count or
/// no cache use, as when it isn't vLLM's.
pub fn parse(page: &str) -> Option<ServerMetrics> {
    let mut preemptions = None::<f64>;
    let mut kv = None::<f64>;
    let mut running = 0.0;
    let mut waiting = 0.0;
    for line in page.lines() {
        if line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = sample(line) else {
            continue;
        };
        match name {
            // Newer vLLM adds `_total` to counters.
            "vllm:num_preemptions_total" | "vllm:num_preemptions" => {
                *preemptions.get_or_insert(0.0) += value;
            }
            // Older vLLM called it `gpu_cache_usage_perc`.
            "vllm:kv_cache_usage_perc" | "vllm:gpu_cache_usage_perc" => {
                kv = Some(kv.map_or(value, |k| k.max(value)));
            }
            "vllm:num_requests_running" => running += value,
            "vllm:num_requests_waiting" => waiting += value,
            _ => {}
        }
    }
    Some(ServerMetrics {
        preemptions: count(preemptions?),
        kv_cache_usage: kv?.clamp(0.0, 1.0),
        requests_running: count(running),
        requests_waiting: count(waiting),
    })
}

/// A sample line's name and value: `name{labels} value [timestamp]`.
fn sample(line: &str) -> Option<(&str, f64)> {
    let (name, rest) = match line.find('{') {
        Some(at) => {
            let close = line[at..].find('}')? + at;
            (&line[..at], &line[close + 1..])
        }
        None => line.split_once(' ')?,
    };
    let value: f64 = rest.split_whitespace().next()?.parse().ok()?;
    value.is_finite().then_some((name.trim(), value))
}

/// A counter's value as a whole number; the page writes counts as floats.
fn count(value: f64) -> u64 {
    if value <= 0.0 {
        0
    } else {
        // Counts are whole and far below 2^53, so the conversion is exact.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked positive and rounded; counts fit easily"
        )]
        let n = value.round() as u64;
        n
    }
}

/// The `/metrics` address for a model server's API address, such as
/// `http://127.0.0.1:8000/v1`.
pub fn url(api_url: &str) -> String {
    let base = api_url.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    format!("{base}/metrics")
}

/// Reads the server's counters.
///
/// # Errors
///
/// Fails if the page can't be fetched within `timeout`, is too large, or
/// isn't vLLM's.
pub fn read(api_url: &str, timeout: Duration) -> Result<ServerMetrics, String> {
    let url = url(api_url);
    // No proxy: the model is reached directly, never through the egress proxy.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(true)
        .proxy(None)
        .timeout_global(Some(timeout))
        .build()
        .into();
    let mut response = agent
        .get(&url)
        .call()
        .map_err(|e| format!("cannot read {url}: {e}"))?;
    let page = response
        .body_mut()
        .with_config()
        .limit(MAX_PAGE_BYTES)
        .read_to_string()
        .map_err(|e| format!("cannot read {url}: {e}"))?;
    parse(&page).ok_or_else(|| format!("{url} has no vLLM cache counters"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Part of the page the model server gave on December 14, 2026, idle.
    const SAMPLE: &str = include_str!("metrics-sample.txt");

    #[test]
    fn reads_the_servers_page() {
        let m = parse(SAMPLE).unwrap();
        assert_eq!(m.preemptions, 0);
        assert!(m.kv_cache_usage.abs() < f64::EPSILON, "{m:?}");
        assert_eq!((m.requests_running, m.requests_waiting), (0, 0));
    }

    #[test]
    fn adds_engines_and_keeps_the_fullest_cache() {
        let page = "\
# TYPE vllm:num_preemptions counter
vllm:num_preemptions_total{model_name=\"m\",engine=\"0\"} 3.0
vllm:num_preemptions_total{model_name=\"m\",engine=\"1\"} 2.0
vllm:kv_cache_usage_perc{engine=\"0\"} 0.25
vllm:kv_cache_usage_perc{engine=\"1\"} 0.75
vllm:num_requests_running{engine=\"0\"} 2
vllm:num_requests_waiting{engine=\"0\"} 1 1734200000000
vllm:num_preemptions_created{engine=\"0\"} 1.7e9
";
        let m = parse(page).unwrap();
        assert_eq!(m.preemptions, 5);
        assert!((m.kv_cache_usage - 0.75).abs() < 1e-9);
        assert_eq!((m.requests_running, m.requests_waiting), (2, 1));
    }

    #[test]
    fn reads_older_names_and_refuses_other_pages() {
        let old = "vllm:num_preemptions 4\nvllm:gpu_cache_usage_perc 0.5\n";
        assert_eq!(parse(old).unwrap().preemptions, 4);
        assert_eq!(parse("python_gc_objects_collected_total 10\n"), None);
        assert_eq!(parse("<html>not found</html>"), None);
    }

    #[test]
    fn finds_the_page_beside_the_api() {
        assert_eq!(
            url("http://127.0.0.1:8000/v1"),
            "http://127.0.0.1:8000/metrics"
        );
        assert_eq!(
            url("http://127.0.0.1:8000/v1/"),
            "http://127.0.0.1:8000/metrics"
        );
        assert_eq!(url("http://h:9"), "http://h:9/metrics");
    }
}
