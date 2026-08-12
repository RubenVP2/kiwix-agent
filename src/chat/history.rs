use serde_json::{Value, json};

pub const DROPPED_MARKER: &str = "was too large for the context window";

pub fn dropped(name: &str) -> String {
    format!("(the {name} result {DROPPED_MARKER}; narrow the query or lower `limit`)")
}

pub enum Turn {
    User(String),
    Assistant(String),
    Tool { name: String, content: String },
}

impl Turn {
    fn len(&self) -> usize {
        match self {
            Turn::User(text) | Turn::Assistant(text) => text.len(),
            Turn::Tool { name, content } => name.len() + content.len(),
        }
    }

    fn to_message(&self) -> Value {
        match self {
            Turn::User(text) => json!({"role": "user", "content": text}),
            Turn::Assistant(text) => json!({"role": "assistant", "content": text}),
            Turn::Tool { name, content } => {
                json!({"role": "tool", "name": name, "content": content})
            }
        }
    }
}

pub struct History {
    turns: Vec<Turn>,
    budget: usize,
}

impl History {
    pub fn new(budget: usize) -> Self {
        Self {
            turns: Vec::new(),
            budget,
        }
    }

    pub fn push(&mut self, turn: Turn) {
        self.turns.push(turn);
        self.shrink();
    }

    pub fn messages(&self, system: &str) -> Vec<Value> {
        let mut messages = Vec::with_capacity(self.turns.len() + 1);
        messages.push(json!({"role": "system", "content": system}));
        messages.extend(self.turns.iter().map(Turn::to_message));
        messages
    }

    fn total(&self) -> usize {
        self.turns.iter().map(Turn::len).sum()
    }

    fn shrink(&mut self) {
        let last = self.turns.len().saturating_sub(1);

        for index in 0..self.turns.len() {
            if self.total() <= self.budget {
                return;
            }
            let Turn::Tool { name, content } = &self.turns[index] else {
                continue;
            };
            if content.contains(DROPPED_MARKER) {
                continue;
            }
            let replacement = dropped(name);
            if index == last && self.total() - content.len() + replacement.len() > self.budget {
                continue;
            }
            if let Turn::Tool { content, .. } = &mut self.turns[index] {
                *content = replacement;
            }
        }

        while self.turns.len() > 1 && self.total() > self.budget {
            self.turns.remove(0);
        }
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
        history.push(Turn::Tool {
            name: "list_books".to_string(),
            content: "one book".to_string(),
        });

        let messages = history.messages("sys");

        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[1]["name"], "list_books");
    }

    #[test]
    fn nothing_is_evicted_below_the_budget() {
        let mut history = History::new(1_000);
        history.push(Turn::User("what is BGP".to_string()));
        history.push(Turn::Tool {
            name: "get_article".to_string(),
            content: "a".repeat(100),
        });
        history.push(Turn::Assistant("a routing protocol".to_string()));

        assert!(
            !contents(&history)
                .iter()
                .any(|text| text.contains(DROPPED_MARKER))
        );
    }

    #[test]
    fn the_oldest_tool_result_is_dropped_first() {
        let mut history = History::new(350);
        history.push(Turn::User("first".to_string()));
        history.push(Turn::Tool {
            name: "get_article".to_string(),
            content: "a".repeat(200),
        });
        history.push(Turn::User("second".to_string()));
        history.push(Turn::Tool {
            name: "get_article".to_string(),
            content: "b".repeat(200),
        });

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
        history.push(Turn::Tool {
            name: "get_article".to_string(),
            content: "a".repeat(400),
        });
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
        history.push(Turn::Tool {
            name: "get_article".to_string(),
            content: "z".repeat(500),
        });

        let contents = contents(&history);

        assert!(contents.iter().any(|text| text.starts_with("zzz")));
    }
}
