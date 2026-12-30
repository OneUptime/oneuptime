use std::collections::BTreeMap;

/// A series of an exporter's answer in Prometheus' text format.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportedSeries {
    pub metric: String,
    /// Its labels. One that is empty is none, as Prometheus and the collectors have it.
    pub labels: BTreeMap<String, String>,
    pub value: f64,
}

impl ExportedSeries {
    /// What the exporter answered. A line that is no series ends the reading with an error.
    pub fn read(answer: &str) -> Result<Vec<Self>, String> {
        let lines = answer.lines().map(str::trim);
        let lines = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
        lines
            .map(|line| Self::of(line).ok_or_else(|| format!("no series: {line}")))
            .collect()
    }

    fn of(line: &str) -> Option<Self> {
        let (what, value) = line.rsplit_once(' ')?;
        let (metric, mut text) = what.split_once('{').unwrap_or((what, ""));
        let mut labels = BTreeMap::new();
        while let Some((key, after)) = text.split_once("=\"") {
            let mut value = String::new();
            let mut chars = after.chars();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => value.push(match chars.next()? {
                        'n' => '\n',
                        escaped => escaped,
                    }),
                    char => value.push(char),
                }
            }
            if !value.is_empty() {
                labels.insert(key.trim_start_matches([',', ' ']).to_string(), value);
            }
            text = chars.as_str();
        }
        Some(Self {
            metric: metric.to_string(),
            labels,
            value: value.parse().ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_read_as_it_was_written() {
        let answer = "# HELP up Whether it answers.\n# TYPE up gauge\nup 1\n\
            disk{name=\"C:\\\\ {a}, b=\\\"c\\\"\",unit=\"\",note=\"two\\nlines\"} 1.5e+3\n";
        let labels = [("name", "C:\\ {a}, b=\"c\""), ("note", "two\nlines")];
        let expected = [
            ("up", BTreeMap::new(), 1.0),
            (
                "disk",
                labels
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .into(),
                1500.0,
            ),
        ];
        let expected = expected.map(|(metric, labels, value)| ExportedSeries {
            metric: metric.to_string(),
            labels,
            value,
        });
        assert_eq!(ExportedSeries::read(answer), Ok(expected.to_vec()));
        assert!(ExportedSeries::read("disk{name=\"never closed} 1").is_err());
        assert!(ExportedSeries::read("disk one").is_err());
    }
}
