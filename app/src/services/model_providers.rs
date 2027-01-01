//! Who answers for a model, and with which of the project's keys.

use laravel::ai::{ProviderTarget, RateLimited};
use laravel::config::Section;
use laravel::config::ai::{Anthropic, Gemini, OpenAi};

use super::failures::{Mistake, mistake};
use super::plans::{self, Stopped};
use super::secrets;

/// Other addresses for the providers, such as the stand-in of `scripts/crash-test.sh`. Every project's keys go there,
/// so these have names of their own that nobody sets by accident.
#[derive(Clone, Section)]
pub struct ProviderUrls {
    #[env("STACSHIP_ANTHROPIC_URL")]
    pub anthropic: Option<String>,
    #[env("STACSHIP_OPENAI_URL")]
    pub openai: Option<String>,
    #[env("STACSHIP_GEMINI_URL")]
    pub gemini: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Anthropic,
    OpenAi,
    Gemini,
}

const PROVIDERS: [Provider; 3] = [Provider::Anthropic, Provider::OpenAi, Provider::Gemini];
/// Providers' own names are much shorter.
const MAX_MODEL: usize = 100;

impl Provider {
    pub fn title(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Google",
        }
    }

    /// The secret that holds the project's key for it.
    pub fn key_name(self) -> &'static str {
        match self {
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
        }
    }

    pub fn of_key(name: &str) -> Option<Self> {
        PROVIDERS.into_iter().find(|provider| provider.key_name() == name)
    }

    fn of_model(model: &str) -> laravel::Result<Self> {
        let is_o_series = || {
            let mut letters = model.chars();
            letters.next() == Some('o') && letters.next().is_some_and(|next| next.is_ascii_digit())
        };
        let is_name = model.len() <= MAX_MODEL && model.chars().all(|letter| letter.is_ascii_graphic());
        if is_name && model.starts_with("claude-") {
            Ok(Self::Anthropic)
        } else if is_name && (model.starts_with("gpt-") || is_o_series()) {
            Ok(Self::OpenAi)
        } else if is_name && model.starts_with("gemini-") {
            Ok(Self::Gemini)
        } else {
            let shown: String = model.chars().take(MAX_MODEL).collect();
            Err(mistake(format!(
                "StacShip doesn't know whose model `{shown}` is. Use the provider's own name for a model of Anthropic \
                 (`claude-…`), OpenAI (`gpt-…`) or Google (`gemini-…`)"
            )))
        }
    }
}

/// The provider of one model with the project's key. Made for one prompt and never kept, so a new key counts at once.
pub struct Access {
    pub provider: Provider,
    key: String,
}

pub async fn access(project_id: u64, model: &str) -> laravel::Result<Access> {
    if let Some(stopped) = plans::of_project(project_id).await?.stopped {
        return Err(mistake(match stopped {
            Stopped::Suspended => "the project is suspended",
            Stopped::Deleted => "the project was deleted",
        }));
    }
    let provider = Provider::of_model(model)?;
    let name = provider.key_name();
    let key = secrets::find(project_id, name).await?.ok_or_else(|| {
        mistake(format!(
            "`{model}` needs this project's key for {}. Put {name} in `.env`, run `stacship secrets set {name} \
             --env-file .env`, and try the run again",
            provider.title()
        ))
    })?;

    Ok(Access {
        provider,
        key: key.value.to_string(),
    })
}

impl Access {
    pub fn target(&self) -> ProviderTarget {
        let config = laravel::config();
        let urls = config.section::<ProviderUrls>();
        let key = self.key.as_str();
        match self.provider {
            Provider::Anthropic => {
                let config = Anthropic::with_api_key(key);
                match &urls.anthropic {
                    Some(url) => config.base_url(url).into(),
                    None => config.into(),
                }
            }
            Provider::OpenAi => {
                let config = OpenAi::with_api_key(key);
                match &urls.openai {
                    Some(url) => config.base_url(url).into(),
                    None => config.into(),
                }
            }
            Provider::Gemini => {
                let config = Gemini::with_api_key(key);
                match &urls.gemini {
                    Some(url) => config.base_url(url).into(),
                    None => config.into(),
                }
            }
        }
    }

    /// Say what a developer can do about the provider's answer, and never repeat the key.
    pub fn explain(&self, error: laravel::Error) -> laravel::Error {
        use laravel::ai::ProviderError;

        let status = error.downcast_ref::<ProviderError>().and_then(|problem| problem.status);
        if status == Some(401) {
            return mistake(format!(
                "{} refused this project's key. Save one that works with `stacship secrets set {} --env-file .env`, and \
                 try the run again",
                self.provider.title(),
                self.provider.key_name()
            ));
        }
        if !error.is::<Mistake>() && !error.is::<RateLimited>() && error.to_string().contains(&self.key) {
            return mistake(format!("{} refused the request", self.provider.title()));
        }

        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_name_says_whose_it_is() {
        for (model, provider) in [
            ("claude-opus-5-6", Provider::Anthropic),
            ("gpt-6.2-sol", Provider::OpenAi),
            ("o3", Provider::OpenAi),
            ("gemini-4-neon", Provider::Gemini),
        ] {
            assert_eq!(Provider::of_model(model).unwrap(), provider);
        }
        for unknown in ["", "llama-4", "opus", "Claude-opus", "claude-\n", &"claude-".repeat(20)] {
            assert!(Provider::of_model(unknown).is_err(), "{unknown}");
        }
    }
}
