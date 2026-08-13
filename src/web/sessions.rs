use std::collections::VecDeque;
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::chat::history::History;

pub type Shared = Arc<Mutex<History>>;

pub struct Sessions {
    stored: Mutex<VecDeque<(String, Shared)>>,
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

    // Lends a handle rather than moving the history out and back: two questions arriving on one
    // session used to each start from an empty history, and whichever finished last overwrote the
    // other's turns. Now the second waits on the returned mutex.
    pub async fn get(&self, id: &str) -> Shared {
        let mut stored = self.stored.lock().await;

        if let Some(index) = stored.iter().position(|(stored_id, _)| stored_id == id) {
            let entry = stored.remove(index).expect("the index came from a search");
            let shared = Arc::clone(&entry.1);
            stored.push_back(entry);
            return shared;
        }

        let shared: Shared = Arc::new(Mutex::new(History::new(self.budget)));
        stored.push_back((id.to_string(), Arc::clone(&shared)));
        while stored.len() > self.cap {
            stored.pop_front();
        }

        shared
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::chat::history::Turn;

    async fn contents(shared: &Shared) -> Vec<String> {
        shared
            .lock()
            .await
            .messages("sys")
            .into_iter()
            .map(|message| message["content"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    async fn say(sessions: &Sessions, id: &str, text: &str) {
        let shared = sessions.get(id).await;
        shared.lock().await.push(Turn::User(text.to_string()));
    }

    #[tokio::test]
    async fn an_unknown_identifier_starts_a_fresh_history() {
        let sessions = Sessions::new(8, 6_000);

        let history = sessions.get("never-seen").await;

        assert_eq!(contents(&history).await, ["sys"]);
    }

    #[tokio::test]
    async fn a_stored_history_comes_back_for_the_same_identifier() {
        let sessions = Sessions::new(8, 6_000);
        say(&sessions, "phone", "remember me").await;

        let restored = sessions.get("phone").await;

        assert!(
            contents(&restored)
                .await
                .contains(&"remember me".to_string())
        );
    }

    #[tokio::test]
    async fn two_devices_keep_separate_histories() {
        let sessions = Sessions::new(8, 6_000);
        say(&sessions, "phone", "from the phone").await;

        let laptop = sessions.get("laptop").await;

        assert!(
            !contents(&laptop)
                .await
                .contains(&"from the phone".to_string())
        );
        assert!(
            contents(&sessions.get("phone").await)
                .await
                .contains(&"from the phone".to_string()),
            "the phone's own history did not survive"
        );
    }

    #[tokio::test]
    async fn the_least_recent_session_is_evicted_past_the_cap() {
        let sessions = Sessions::new(2, 6_000);
        for id in ["first", "second", "third"] {
            say(&sessions, id, id).await;
        }

        let first = sessions.get("first").await;
        let third = sessions.get("third").await;

        assert!(!contents(&first).await.contains(&"first".to_string()));
        assert!(contents(&third).await.contains(&"third".to_string()));
    }

    #[tokio::test]
    async fn touching_a_session_keeps_it_from_being_evicted() {
        let sessions = Sessions::new(2, 6_000);
        for id in ["first", "second"] {
            say(&sessions, id, id).await;
        }

        say(&sessions, "first", "again").await;
        say(&sessions, "third", "third").await;

        let first = sessions.get("first").await;

        assert!(contents(&first).await.contains(&"again".to_string()));
    }

    #[tokio::test]
    async fn concurrent_questions_on_one_session_both_land() {
        let sessions = Arc::new(Sessions::new(8, 6_000));

        let writers: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|text| {
                let sessions = Arc::clone(&sessions);
                tokio::spawn(async move { say(&sessions, "phone", text).await })
            })
            .collect();
        for writer in writers {
            writer.await.expect("the writer finishes");
        }

        let contents = contents(&sessions.get("phone").await).await;

        assert!(contents.contains(&"first".to_string()), "{contents:?}");
        assert!(contents.contains(&"second".to_string()), "{contents:?}");
    }
}
