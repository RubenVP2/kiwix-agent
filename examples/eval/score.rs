use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Case {
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<String>,
    #[serde(default)]
    pub expect_tools: Vec<String>,
    #[serde(default)]
    pub expect_any: Vec<String>,
    #[serde(default)]
    pub expect_none: Vec<String>,
    #[serde(default)]
    pub max_rounds: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Observation {
    pub answer: String,
    pub tools: Vec<String>,
    pub failed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Score {
    pub passed: bool,
    pub reasons: Vec<String>,
}

// Ordered subsequence rather than exact equality: a model that calls `list_books` first or
// retries a search before `get_article` still followed the expected tool progression.
pub fn tools_match(expected: &[String], actual: &[String]) -> bool {
    let mut wanted = expected.iter();
    let Some(mut next) = wanted.next() else {
        return true;
    };

    for called in actual {
        if called == next {
            match wanted.next() {
                Some(following) => next = following,
                None => return true,
            }
        }
    }

    false
}

pub fn score_case(case: &Case, obs: &Observation) -> Score {
    if let Some(err) = &obs.failed {
        return Score {
            passed: false,
            reasons: vec![format!("error: {err}")],
        };
    }

    let mut reasons = Vec::new();

    if obs.answer.trim().is_empty() {
        reasons.push("empty answer".to_string());
    }

    if !tools_match(&case.expect_tools, &obs.tools) {
        reasons.push(format!(
            "expected tools [{}], got [{}]",
            case.expect_tools.join(" -> "),
            obs.tools.join(" -> ")
        ));
    }

    let lower = obs.answer.to_lowercase();

    if !case.expect_any.is_empty()
        && !case
            .expect_any
            .iter()
            .any(|needle| lower.contains(&needle.to_lowercase()))
    {
        reasons.push(format!(
            "answer missing any of [{}]",
            case.expect_any.join(", ")
        ));
    }

    for forbidden in &case.expect_none {
        if lower.contains(&forbidden.to_lowercase()) {
            reasons.push(format!("answer contained forbidden {forbidden:?}"));
        }
    }

    Score {
        passed: reasons.is_empty(),
        reasons,
    }
}

pub fn pass_rate(passed: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        passed as f64 / total as f64
    }
}

pub fn meets_threshold(passed: usize, total: usize, min_pass: f64) -> bool {
    // Small epsilon absorbs binary-float rounding on ratios like 4/5 against 0.8.
    total > 0 && pass_rate(passed, total) + 1e-9 >= min_pass
}
