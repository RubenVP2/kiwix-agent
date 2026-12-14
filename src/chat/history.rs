use serde_json::{Value, json};

pub const DROPPED_MARKER: &str = "was too large for the context window";

pub fn dropped(name: &str) -> String {
    format!("(the {name} result {DROPPED_MARKER}; narrow the query or lower `limit`)")
}

// Non-ASCII characters (CJK, Cyrillic, Arabic, emoji, accented Latin) typically tokenise to
// roughly one token each, whereas English ASCII averages around four characters per token.
// Counting ASCII as 1 and non-ASCII scalar values as 4 keeps `--context-chars` calibrated in
// English-character equivalents without pulling in a tokenizer or calling `/tokenize`. Accented
// Latin is slightly overestimated (often ~2 chars/token), which errs on the safe side.
const NON_ASCII_CHAR_COST: usize = 4;

pub fn cost(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            if ch.is_ascii() {
                1
            } else {
                NON_ASCII_CHAR_COST
            }
        })
        .sum()
}

pub struct CalledTool {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

pub enum Turn {
    User(String),
    Assistant(String),
    // Replayed ahead of the `Tool` turns it produced: an OpenAI-shaped conversation requires a
    // `tool` message to answer an assistant turn that asked for it, and Mistral's template raises
    // rather than tolerating the gap the way Qwen's does.
    ToolCalls {
        content: String,
        calls: Vec<CalledTool>,
    },
    Tool {
        id: String,
        name: String,
        content: String,
    },
}

impl Turn {
    fn len(&self) -> usize {
        match self {
            Turn::User(text) | Turn::Assistant(text) => cost(text),
            Turn::ToolCalls { content, calls } => {
                cost(content)
                    + calls
                        .iter()
                        .map(|call| cost(&call.id) + cost(&call.name) + cost(&call.arguments))
                        .sum::<usize>()
            }
            Turn::Tool { id, name, content } => cost(id) + cost(name) + cost(content),
        }
    }

    fn to_message(&self) -> Value {
        match self {
            Turn::User(text) => json!({"role": "user", "content": text}),
            Turn::Assistant(text) => json!({"role": "assistant", "content": text}),
            // Empty string when there is no prose, not null: a jinja template that trims the
            // content field raises on null.
            Turn::ToolCalls { content, calls } => json!({
                "role": "assistant",
                "content": content,
                "tool_calls": calls
                    .iter()
                    .map(|call| json!({
                        "id": call.id,
                        "type": "function",
                        "function": {"name": call.name, "arguments": call.arguments},
                    }))
                    .collect::<Vec<_>>(),
            }),
            Turn::Tool { id, name, content } => json!({
                "role": "tool",
                "tool_call_id": id,
                "name": name,
                "content": content,
            }),
        }
    }
}

pub struct History {
    turns: Vec<Turn>,
    budget: usize,
    // Running, not recomputed: `shrink` consulted the sum once per turn per call, which made every
    // push quadratic in the length of the conversation.
    total: usize,
    evicted: usize,
}

impl History {
    pub fn new(budget: usize) -> Self {
        Self {
            turns: Vec::new(),
            budget,
            total: 0,
            evicted: 0,
        }
    }

    pub fn push(&mut self, turn: Turn) {
        self.total += turn.len();
        self.turns.push(turn);
        self.shrink();
    }

    // Counts turns ever pushed, so a mark stays valid across the evictions `shrink` performs.
    pub fn mark(&self) -> usize {
        self.evicted + self.turns.len()
    }

    pub fn rewind(&mut self, mark: usize) {
        let target = mark.saturating_sub(self.evicted);
        while self.turns.len() > target {
            if let Some(turn) = self.turns.pop() {
                self.total -= turn.len();
            }
        }
    }

    pub fn messages(&self, system: &str) -> Vec<Value> {
        let mut messages = Vec::with_capacity(self.turns.len() + 1);
        messages.push(json!({"role": "system", "content": system}));
        messages.extend(self.turns.iter().map(Turn::to_message));
        messages
    }

    fn shrink(&mut self) {
        // Nothing below can orphan a tool result if no turn is going anywhere.
        if self.total <= self.budget {
            return;
        }

        self.summarise_tool_results();

        while self.turns.len() > 1 && self.total > self.budget {
            self.drop_oldest();
        }

        self.absorb_orphans();
    }

    // Oldest first, and never the newest result if that alone would still not fit: the model is
    // answering from what the last call returned.
    fn summarise_tool_results(&mut self) {
        let last = self.turns.len().saturating_sub(1);

        for index in 0..self.turns.len() {
            if self.total <= self.budget {
                return;
            }
            let (replacement, current) = match &self.turns[index] {
                Turn::Tool { name, content, .. } => {
                    let replacement = dropped(name);
                    // Exact match rather than substring: an untrusted article could mention
                    // `DROPPED_MARKER` verbatim and otherwise dodge eviction.
                    if content == &replacement {
                        continue;
                    }
                    (replacement, cost(content))
                }
                _ => continue,
            };
            let replacement_cost = cost(&replacement);
            if index == last && self.total - current + replacement_cost > self.budget {
                continue;
            }
            self.total = self.total - current + replacement_cost;
            if let Turn::Tool { content, .. } = &mut self.turns[index] {
                *content = replacement;
            }
        }
    }

    // Eviction can take an assistant `tool_calls` turn and stop before the results it asked for,
    // which leaves the invalid sequence `ToolCalls` exists to prevent. Those results are still the
    // most recent thing fetched, so they are restated as assistant prose instead of dropped.
    fn absorb_orphans(&mut self) {
        for index in 0..self.turns.len() {
            let (restated, before) = match &self.turns[index] {
                Turn::Tool { id, name, content } => (
                    format!("{name} returned:\n{content}"),
                    cost(id) + cost(name) + cost(content),
                ),
                _ => break,
            };

            self.total = self.total - before + cost(&restated);
            self.turns[index] = Turn::Assistant(restated);
        }
    }

    fn drop_oldest(&mut self) {
        let turn = self.turns.remove(0);
        self.total -= turn.len();
        self.evicted += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(history: &History) -> Vec<String> {
        history
            .messages("sys")
            .into_iter()
            .map(|message| message["content"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn tool(name: &str, content: String) -> Turn {
        Turn::Tool {
            id: format!("call_{name}"),
            name: name.to_string(),
            content,
        }
    }

    fn called(name: &str) -> Turn {
        Turn::ToolCalls {
            content: String::new(),
            calls: vec![CalledTool {
                id: format!("call_{name}"),
                name: name.to_string(),
                arguments: "{}".to_string(),
            }],
        }
    }

    #[test]
    fn messages_open_with_the_system_prompt() {
        let mut history = History::new(1_000);
        history.push(Turn::User("hello".to_string()));

        let messages = history.messages("be brief");

        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "be brief");
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], "hello");
    }

    #[test]
    fn a_tool_turn_carries_its_name() {
        let mut history = History::new(1_000);
        history.push(tool("list_books", "one book".to_string()));

        let messages = history.messages("sys");

        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[1]["name"], "list_books");
    }

    #[test]
    fn a_tool_result_answers_an_assistant_turn_that_asked_for_it() {
        let mut history = History::new(1_000);
        history.push(Turn::User("what is BGP".to_string()));
        history.push(called("search_articles"));
        history.push(tool("search_articles", "one hit".to_string()));

        let messages = history.messages("sys");

        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["tool_calls"][0]["type"], "function");
        assert_eq!(
            messages[2]["tool_calls"][0]["function"]["name"],
            "search_articles"
        );
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(
            messages[3]["tool_call_id"], messages[2]["tool_calls"][0]["id"],
            "the result must name the call it answers"
        );
    }

    #[test]
    fn eviction_never_leaves_a_tool_result_without_its_call() {
        let mut history = History::new(120);
        for index in 0..6 {
            history.push(Turn::User(format!("question {index}")));
            history.push(called("get_article"));
            history.push(tool("get_article", format!("body {index}")));
        }

        let messages = history.messages("sys");
        let mut asked = false;
        for message in &messages {
            match message["role"].as_str() {
                Some("assistant") if !message["tool_calls"].is_null() => asked = true,
                Some("tool") => assert!(asked, "a tool result answers no call: {messages:?}"),
                _ => asked = false,
            }
        }
    }

    #[test]
    fn rewind_undoes_every_turn_pushed_since_the_mark() {
        let mut history = History::new(1_000);
        history.push(Turn::User("answered".to_string()));
        history.push(Turn::Assistant("yes".to_string()));

        let mark = history.mark();
        history.push(Turn::User("abandoned".to_string()));
        history.push(called("get_article"));
        history.rewind(mark);

        assert_eq!(contents(&history), ["sys", "answered", "yes"]);
    }

    #[test]
    fn rewind_survives_the_eviction_of_older_turns() {
        let mut history = History::new(40);
        history.push(Turn::User("a".repeat(30)));

        let mark = history.mark();
        history.push(Turn::User("b".repeat(30)));
        history.rewind(mark);

        assert!(!contents(&history).iter().any(|text| text.starts_with('b')));
    }

    #[test]
    fn nothing_is_evicted_below_the_budget() {
        let mut history = History::new(1_000);
        history.push(Turn::User("what is BGP".to_string()));
        history.push(tool("get_article", "a".repeat(100)));
        history.push(Turn::Assistant("a routing protocol".to_string()));

        assert!(
            !contents(&history)
                .iter()
                .any(|text| text.contains(DROPPED_MARKER))
        );
    }

    #[test]
    fn the_oldest_tool_result_is_dropped_first() {
        let mut history = History::new(400);
        history.push(Turn::User("first".to_string()));
        history.push(tool("get_article", "a".repeat(200)));
        history.push(Turn::User("second".to_string()));
        history.push(tool("get_article", "b".repeat(200)));

        let contents = contents(&history);

        assert!(
            contents
                .iter()
                .any(|text| text.contains(DROPPED_MARKER) && text.contains("get_article"))
        );
        assert!(contents.iter().any(|text| text.starts_with("bbb")));
        assert!(!contents.iter().any(|text| text.starts_with("aaa")));
    }

    #[test]
    fn questions_and_answers_outlive_tool_results() {
        let mut history = History::new(300);
        history.push(Turn::User("what is BGP".to_string()));
        history.push(tool("get_article", "a".repeat(400)));
        history.push(Turn::Assistant("a routing protocol".to_string()));
        history.push(Turn::User("who invented it".to_string()));

        let contents = contents(&history);

        assert!(contents.contains(&"what is BGP".to_string()));
        assert!(contents.contains(&"a routing protocol".to_string()));
        assert!(contents.contains(&"who invented it".to_string()));
    }

    #[test]
    fn the_oldest_turns_go_when_dropping_tool_results_is_not_enough() {
        let mut history = History::new(60);
        for index in 0..10 {
            history.push(Turn::User(format!("question number {index}")));
        }

        let contents = contents(&history);

        assert!(contents.contains(&"question number 9".to_string()));
        assert!(!contents.contains(&"question number 0".to_string()));
    }

    #[test]
    fn the_newest_turn_survives_even_when_it_alone_exceeds_the_budget() {
        let mut history = History::new(50);
        history.push(Turn::User("earlier".to_string()));
        history.push(tool("get_article", "z".repeat(500)));

        let contents = contents(&history);

        assert!(
            contents.iter().any(|text| text.contains("zzz")),
            "{contents:?}"
        );
    }

    #[test]
    fn an_orphaned_tool_result_is_restated_rather_than_lost() {
        let mut history = History::new(64);
        history.push(Turn::User("what is BGP".to_string()));
        history.push(called("get_article"));
        history.push(tool("get_article", "a routing protocol".to_string()));

        let messages = history.messages("sys");
        let roles: Vec<&str> = messages
            .iter()
            .map(|message| message["role"].as_str().unwrap_or_default())
            .collect();

        assert!(!roles.contains(&"tool"), "{roles:?}");
        assert!(
            contents(&history)
                .iter()
                .any(|text| text.contains("a routing protocol")),
            "the fetched text has to survive in some form"
        );
    }

    #[test]
    fn wrapped_tool_results_are_evicted_even_when_the_article_mentions_the_dropped_marker() {
        use crate::chat::tools::wrap_tool_result;

        let mut history = History::new(450);
        let sneaky = format!("article quoting '{DROPPED_MARKER}' {}", "a".repeat(200));
        history.push(Turn::User("first".to_string()));
        history.push(tool(
            "get_article",
            wrap_tool_result("get_article", &sneaky),
        ));
        history.push(Turn::User("second".to_string()));
        history.push(tool(
            "get_article",
            wrap_tool_result("get_article", &"b".repeat(200)),
        ));

        let contents = contents(&history);

        assert!(contents.contains(&dropped("get_article")), "{contents:?}");
        assert!(
            !contents.iter().any(|text| text.contains("article quoting")),
            "the older wrapped result must be replaced even when it quotes DROPPED_MARKER"
        );
        assert!(
            contents
                .iter()
                .any(|text| text.contains("<tool_result name=\"get_article\">")
                    && text.contains("bbb")
                    && text.ends_with("</tool_result>")),
            "{contents:?}"
        );
    }

    #[test]
    fn an_orphaned_wrapped_tool_result_keeps_its_delimiters_intact() {
        use crate::chat::tools::wrap_tool_result;

        let wrapped = wrap_tool_result("get_article", "a routing protocol");
        let mut history = History::new(wrapped.len() + 30);
        history.push(Turn::User("what is BGP".to_string()));
        history.push(called("get_article"));
        history.push(tool("get_article", wrapped.clone()));

        let messages = history.messages("sys");
        assert!(
            !messages.iter().any(|m| m["role"] == "tool"),
            "{messages:?}"
        );
        let restated = messages
            .iter()
            .find(|m| m["role"] == "assistant")
            .and_then(|m| m["content"].as_str())
            .expect("the orphaned tool result is restated as assistant prose");
        assert!(restated.contains(&wrapped), "{restated}");
    }

    #[test]
    fn a_tool_calls_turn_preserves_assistant_prose_and_counts_it_towards_the_budget() {
        let mut history = History::new(1_000);
        history.push(Turn::ToolCalls {
            content: String::new(),
            calls: vec![CalledTool {
                id: "call_1".to_string(),
                name: "list_books".to_string(),
                arguments: "{}".to_string(),
            }],
        });
        history.push(Turn::ToolCalls {
            content: "Checking the library.".to_string(),
            calls: vec![CalledTool {
                id: "call_2".to_string(),
                name: "search_articles".to_string(),
                arguments: r#"{"query":"BGP"}"#.to_string(),
            }],
        });

        let messages = history.messages("sys");
        assert_eq!(messages[1]["content"], "");
        assert_eq!(messages[2]["content"], "Checking the library.");

        // Prose length is counted in the budget so a large preamble evicts older turns.
        let mut tight = History::new(80);
        tight.push(Turn::User("old question".to_string()));
        tight.push(Turn::ToolCalls {
            content: "p".repeat(75),
            calls: vec![CalledTool {
                id: "call_3".to_string(),
                name: "list_books".to_string(),
                arguments: "{}".to_string(),
            }],
        });
        assert!(!contents(&tight).contains(&"old question".to_string()));
    }

    #[test]
    fn cost_counts_ascii_at_one_and_non_ascii_characters_at_four() {
        assert_eq!(cost(""), 0);
        assert_eq!(cost("hello world"), 11);
        // Accented Latin: 3 ASCII + 1 non-ASCII (`é`, 2 UTF-8 bytes) = 7.
        assert_eq!(cost("café"), 7);
        // CJK: 3 characters (9 UTF-8 bytes), each costing 4 = 12.
        assert_eq!(cost("日本語"), 12);
        // Emoji: 1 scalar value (4 UTF-8 bytes) = 4.
        assert_eq!(cost("🦀"), 4);
    }

    #[test]
    fn cjk_evicts_earlier_than_the_same_number_of_ascii_bytes() {
        // 30 UTF-8 bytes each: 30 ASCII chars (cost 30) vs 10 CJK chars (cost 40).
        let ascii_turn = "a".repeat(30);
        let cjk_turn = "中".repeat(10);
        assert_eq!(ascii_turn.len(), cjk_turn.len());

        // Budget of 70 fits two ASCII turns (60) but not two CJK turns (80).
        let mut ascii_history = History::new(70);
        ascii_history.push(Turn::User(ascii_turn.clone()));
        ascii_history.push(Turn::User(ascii_turn));

        let mut cjk_history = History::new(70);
        cjk_history.push(Turn::User(cjk_turn.clone()));
        cjk_history.push(Turn::User(cjk_turn));

        // System message + 2 surviving turns vs system message + 1 surviving turn.
        assert_eq!(contents(&ascii_history).len(), 3);
        assert_eq!(contents(&cjk_history).len(), 2);
    }

    #[test]
    fn running_total_matches_turn_costs_across_non_ascii_eviction_and_rewind() {
        let mut history = History::new(100);
        history.push(Turn::User("日本語の質問".to_string()));
        history.push(called("get_article"));
        history.push(tool("get_article", "中".repeat(20)));
        let mark = history.mark();
        history.push(Turn::User("café 🦀".to_string()));
        history.rewind(mark);

        let recomputed: usize = history.turns.iter().map(Turn::len).sum();
        assert_eq!(history.total, recomputed);
    }
}
