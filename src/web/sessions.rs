use std::collections::VecDeque;

use tokio::sync::Mutex;

use crate::chat::history::History;

pub struct Sessions {
    stored: Mutex<VecDeque<(String, History)>>,
    cap: usize,
    budget: usize,
}

impl Sessions {
    pub fn new(cap: usize, budget: usize) -> Self {
        Self {
            stored: Mutex::new(VecDeque::new()),
            cap,
            budget,
        }
    }

    pub async fn take(&self, id: &str) -> History {
        let mut stored = self.stored.lock().await;

        match stored.iter().position(|(stored_id, _)| stored_id == id) {
            Some(index) => {
                stored
                    .remove(index)
                    .expect("the index came from a search")
                    .1
            }
            None => History::new(self.budget),
        }
    }

    pub async fn put(&self, id: String, history: History) {
        let mut stored = self.stored.lock().await;

        stored.retain(|(existing, _)| existing != &id);
        stored.push_back((id, history));
        while stored.len() > self.cap {
            stored.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::chat::history::Turn;

    fn contents(history: &History) -> Vec<String> {
        history
            .messages("sys")
            .into_iter()
            .map(|message| message["content"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    #[tokio::test]
    async fn an_unknown_identifier_starts_a_fresh_history() {
        let sessions = Sessions::new(8, 6_000);

        let history = sessions.take("never-seen").await;

        assert_eq!(contents(&history), ["sys"]);
    }

    #[tokio::test]
    async fn a_stored_history_comes_back_for_the_same_identifier() {
        let sessions = Sessions::new(8, 6_000);
        let mut history = sessions.take("phone").await;
        history.push(Turn::User("remember me".to_string()));
        sessions.put("phone".to_string(), history).await;

        let restored = sessions.take("phone").await;

        assert!(contents(&restored).contains(&"remember me".to_string()));
    }

    #[tokio::test]
    async fn two_devices_keep_separate_histories() {
        let sessions = Sessions::new(8, 6_000);
        let mut phone = sessions.take("phone").await;
        phone.push(Turn::User("from the phone".to_string()));
        sessions.put("phone".to_string(), phone).await;

        let laptop = sessions.take("laptop").await;

        assert!(!contents(&laptop).contains(&"from the phone".to_string()));
        assert!(
            contents(&sessions.take("phone").await).contains(&"from the phone".to_string()),
            "the phone's own history did not survive"
        );
    }

    #[tokio::test]
    async fn the_least_recent_session_is_evicted_past_the_cap() {
        let sessions = Sessions::new(2, 6_000);
        for id in ["first", "second", "third"] {
            let mut history = sessions.take(id).await;
            history.push(Turn::User(id.to_string()));
            sessions.put(id.to_string(), history).await;
        }

        let first = sessions.take("first").await;
        let third = sessions.take("third").await;

        assert!(!contents(&first).contains(&"first".to_string()));
        assert!(contents(&third).contains(&"third".to_string()));
    }

    #[tokio::test]
    async fn touching_a_session_keeps_it_from_being_evicted() {
        let sessions = Sessions::new(2, 6_000);
        for id in ["first", "second"] {
            let mut history = sessions.take(id).await;
            history.push(Turn::User(id.to_string()));
            sessions.put(id.to_string(), history).await;
        }

        let mut first = sessions.take("first").await;
        first.push(Turn::User("again".to_string()));
        sessions.put("first".to_string(), first).await;

        let mut third = sessions.take("third").await;
        third.push(Turn::User("third".to_string()));
        sessions.put("third".to_string(), third).await;

        let first = sessions.take("first").await;

        assert!(contents(&first).contains(&"again".to_string()));
    }

    #[tokio::test]
    async fn a_second_put_replaces_rather_than_duplicates_a_session() {
        let sessions = Sessions::new(8, 6_000);

        let mut first = sessions.take("phone").await;
        first.push(Turn::User("stale".to_string()));
        sessions.put("phone".to_string(), first).await;

        let mut second = sessions.take("phone").await;
        second.push(Turn::User("current".to_string()));
        sessions.put("phone".to_string(), second).await;
        sessions.put("phone".to_string(), History::new(6_000)).await;

        assert_eq!(contents(&sessions.take("phone").await), ["sys"]);
    }
}
