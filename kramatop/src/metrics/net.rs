//! Network interface counters and rates from `/proc/net/dev`.

/// Parses `/proc/net/dev` into `(name, rx_bytes, tx_bytes)` rows, loopback
/// included (aggregation decides what to skip).
///
/// The file starts with two header lines that contain no `:`; every data line
/// looks like `  iface: rx_bytes rx_packets ... tx_bytes ...`. Short or
/// malformed lines are skipped, and file order is preserved.
pub fn parse_interfaces(content: &str) -> Vec<(String, u64, u64)> {
    let mut interfaces = Vec::new();

    for line in content.lines() {
        // Interface names may contain ':' in theory; the counters always come
        // after the first one, and names never contain whitespace.
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            continue;
        }

        // Field 0 after the colon is received bytes, field 8 transmitted.
        let mut fields = counters.split_whitespace();
        let Some(rx) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let Some(tx) = fields.nth(7).and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };

        interfaces.push((name.to_string(), rx, tx));
    }

    interfaces
}

/// Bytes per second over an elapsed window; zero when the window is empty or
/// the counters went backwards (interface reset).
pub fn rate(prev: u64, curr: u64, elapsed_secs: f32) -> f32 {
    if elapsed_secs <= 0.0 {
        return 0.0;
    }
    curr.saturating_sub(prev) as f32 / elapsed_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 1000      10    0    0    0     0          0         0     2000      20    0    0    0     0       0          0
  eth0: 5000      50    0    0    0     0          0         0     8000      80    0    0    0     0       0          0
  eth1: 7000      70    0    0    0     0          0         0     9000      90    0    0    0     0       0          0
";

    #[test]
    fn headers_are_ignored() {
        assert!(parse_interfaces("").is_empty());
        let header_only = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
";
        assert!(parse_interfaces(header_only).is_empty());
    }

    #[test]
    fn loopback_is_included() {
        let parsed = parse_interfaces(SAMPLE);
        assert_eq!(parsed[0], ("lo".to_string(), 1000, 2000));
    }

    #[test]
    fn multiple_interfaces_keep_file_order() {
        let parsed = parse_interfaces(SAMPLE);
        let names: Vec<&str> = parsed.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["lo", "eth0", "eth1"]);
        assert_eq!(parsed[1], ("eth0".to_string(), 5000, 8000));
        assert_eq!(parsed[2], ("eth1".to_string(), 7000, 9000));
    }

    #[test]
    fn short_lines_are_skipped() {
        let content = "\
  eth0: 1 2 3
  eth1: not numbers 0 0 0 0 0 0 0 4
  eth2: 10 0 0 0 0 0 0 0 20
  : 1 0 0 0 0 0 0 0 2
";
        let parsed = parse_interfaces(content);
        assert_eq!(parsed, [("eth2".to_string(), 10, 20)]);
    }

    #[test]
    fn rate_over_one_second() {
        assert_eq!(rate(100, 600, 1.0), 500.0);
        assert_eq!(rate(0, 0, 1.0), 0.0);
    }

    #[test]
    fn rate_with_zero_elapsed() {
        assert_eq!(rate(100, 600, 0.0), 0.0);
        assert_eq!(rate(100, 600, -1.0), 0.0);
    }

    #[test]
    fn rate_when_counters_reset() {
        // curr < prev: an interface reset, not negative throughput.
        assert_eq!(rate(500, 100, 1.0), 0.0);
    }
}
