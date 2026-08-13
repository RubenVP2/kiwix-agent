use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use serde_json::{Value, json};

use crate::server::{GetArticleArgs, KiwixServer, SearchArticlesArgs};

pub fn tool_schemas() -> Vec<Value> {
    KiwixServer::tool_router()
        .list_all()
        .into_iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name.as_ref(),
                    "description": tool.description.as_deref().unwrap_or_default(),
                    "parameters": Value::Object((*tool.input_schema).clone()),
                }
            })
        })
        .collect()
}

pub async fn dispatch(server: &KiwixServer, name: &str, arguments: &str) -> String {
    match name {
        "search_articles" => match parse_args::<SearchArticlesArgs>(name, arguments) {
            Ok(args) => text_of(server.search_articles(Parameters(args)).await),
            Err(message) => message,
        },
        "get_article" => match parse_args::<GetArticleArgs>(name, arguments) {
            Ok(args) => text_of(server.get_article(Parameters(args)).await),
            Err(message) => message,
        },
        "list_books" => text_of(server.list_books().await),
        other => format!(
            "Unknown tool `{other}`. The available tools are get_article, list_books \
             and search_articles."
        ),
    }
}

fn parse_args<T: serde::de::DeserializeOwned>(name: &str, arguments: &str) -> Result<T, String> {
    let trimmed = arguments.trim();
    let source = if trimmed.is_empty() { "{}" } else { trimmed };

    serde_json::from_str(source).map_err(|err| {
        format!("Invalid arguments for `{name}`: {err}. Call it again with valid JSON.")
    })
}

fn text_of(result: Result<CallToolResult, McpError>) -> String {
    match result {
        Ok(call) => call
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|text| text.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Err(err) => format!("The tool call failed: {err}"),
    }
}
