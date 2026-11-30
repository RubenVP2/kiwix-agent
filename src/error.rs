use thiserror::Error;

#[derive(Debug, Error)]
pub enum KiwixError {
    #[error("could not reach the server: {0}")]
    Transport(#[from] reqwest::Error),

    #[error("invalid URL: {0}")]
    Url(#[from] url::ParseError),

    #[error("llama-server reported: {message}")]
    Model { message: String },

    #[error("invalid llama API key: header values may only contain visible ASCII characters")]
    InvalidApiKey,

    // The `<detail>` elements are the part that says why.
    #[error("Kiwix returned HTTP {status}: {message}")]
    Api {
        status: u16,
        message: String,
        details: Vec<String>,
    },

    #[error(
        "the response is {content_type}, not text; ZIM archives store media next to articles, \
         and only text entries can be read"
    )]
    UnsupportedContentType { content_type: String },

    #[error(
        "the response body is larger than the {limit} this server will read; ZIM archives store \
         media next to articles"
    )]
    BodyTooLarge { limit: String },

    #[error("could not parse the {kind} response from Kiwix: {source}")]
    Parse {
        kind: &'static str,
        #[source]
        source: roxmltree::Error,
    },
}

impl KiwixError {
    pub fn parse(kind: &'static str, source: roxmltree::Error) -> Self {
        Self::Parse { kind, source }
    }

    // Not a boolean: the line names the book count and the limit, which is what the caller acts on.
    pub fn too_many_books_detail(&self) -> Option<&str> {
        match self {
            Self::Api { details, .. } => details
                .iter()
                .find(|detail| detail.contains("Too many books requested"))
                .map(String::as_str),
            _ => None,
        }
    }

    pub fn is_unreachable(&self) -> bool {
        match self {
            Self::Transport(err) => err.is_connect() || err.is_timeout(),
            _ => false,
        }
    }

    pub fn user_message(&self) -> String {
        match self {
            Self::Api {
                message, details, ..
            } if !details.is_empty() => format!("{message} ({})", details.join("; ")),
            other => other.to_string(),
        }
    }
}
