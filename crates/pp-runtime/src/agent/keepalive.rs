//! Policy state machine and zero-copy prefix RAII guards for `wait` KV-cache keep-alive pings.

use async_openai::types::{
    chat::{ChatCompletionRequestMessage, CreateChatCompletionRequest},
    responses::{CreateResponse, InputItem, PromptCacheRetention},
};
use pp_config::auth::Provider;
use pp_config::config::CacheKeepaliveSettings;
use pp_core::cancellation::CancellationToken;
use pp_llm::{KeepaliveOutcome, OpenAiClient};
use pp_tools::wait::KeepaliveTick;
use std::time::{Duration, Instant};

use super::turn::response_input;

pub(in crate::agent) struct WaitKeepaliveState {
    settings: CacheKeepaliveSettings,
    last_activity: Instant,
    pings: u32,
    stopped: bool,
    prefix_tokens: Option<u64>,
    skip_due_to_24h_retention: bool,
}

impl WaitKeepaliveState {
    #[allow(deprecated)]
    pub(in crate::agent) fn new(
        settings: CacheKeepaliveSettings,
        last_activity: Instant,
        prefix_tokens: Option<u64>,
        response_retention: Option<PromptCacheRetention>,
        provider: Option<Provider>,
    ) -> Self {
        let skip_due_to_24h_retention = response_retention == Some(PromptCacheRetention::Hours24)
            && provider != Some(Provider::OpenaiCodex);
        Self {
            settings,
            last_activity,
            pings: 0,
            stopped: false,
            prefix_tokens,
            skip_due_to_24h_retention,
        }
    }

    fn is_due(&self, now: Instant) -> bool {
        if !self.settings.enabled
            || self.stopped
            || self.skip_due_to_24h_retention
            || self.pings >= self.settings.max_pings
        {
            return false;
        }
        if let Some(tokens) = self.prefix_tokens
            && tokens < self.settings.min_tokens
        {
            return false;
        }
        now.saturating_duration_since(self.last_activity)
            >= Duration::from_secs(self.settings.interval_seconds)
    }

    fn apply_outcome(&mut self, outcome: KeepaliveOutcome, now: Instant) -> KeepaliveTick {
        match outcome {
            KeepaliveOutcome::Refreshed {
                usage,
                early_stopped,
            } => {
                self.pings = self.pings.saturating_add(1);
                self.last_activity = now;
                if !early_stopped
                    && let Some(usage) = usage
                    && usage.input_tokens >= 1024
                    && usage.cached_tokens == Some(0)
                {
                    self.stopped = true;
                    tracing::info!(
                        event = "cache_keepalive_circuit_open",
                        pid = std::process::id(),
                        reason = "zero_cached_tokens",
                        input_tokens = usage.input_tokens,
                        pings = self.pings,
                    );
                }
                KeepaliveTick::Pinged { pings: self.pings }
            }
            KeepaliveOutcome::TransientFailure => {
                self.last_activity = now;
                KeepaliveTick::Idle
            }
            KeepaliveOutcome::FatalFailure => {
                self.stopped = true;
                tracing::warn!(
                    event = "cache_keepalive_circuit_open",
                    pid = std::process::id(),
                    reason = "fatal_http_error",
                    pings = self.pings,
                );
                KeepaliveTick::Idle
            }
            KeepaliveOutcome::Aborted => KeepaliveTick::Idle,
        }
    }

    fn ping_with<G>(
        &mut self,
        now: Instant,
        make_guard: impl FnOnce() -> G,
        estimate: impl FnOnce(&G) -> Option<u64>,
        send: impl FnOnce(&G) -> KeepaliveOutcome,
    ) -> KeepaliveTick {
        if !self.is_due(now) {
            return KeepaliveTick::Idle;
        }
        let guard = make_guard();
        if self.prefix_tokens.is_none() {
            self.prefix_tokens = estimate(&guard);
            if self
                .prefix_tokens
                .is_some_and(|tokens| tokens < self.settings.min_tokens)
            {
                self.stopped = true;
                return KeepaliveTick::Idle;
            }
        }
        let outcome = send(&guard);
        drop(guard);
        self.apply_outcome(outcome, Instant::now())
    }

    pub(in crate::agent) fn ping_completion(
        &mut self,
        request: &mut CreateChatCompletionRequest,
        prefix_len: usize,
        client: &mut OpenAiClient,
        stats_context: &pp_stats::RequestContext,
        cancellation: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> KeepaliveTick {
        self.ping_with(
            Instant::now(),
            || CompletionPrefixGuard::new(request, prefix_len),
            |guard| pp_core::context::estimate_tokens(guard.request()).ok(),
            |guard| {
                client.keepalive_completion(
                    guard.request(),
                    Some(stats_context),
                    cancellation,
                    is_settled,
                )
            },
        )
    }

    pub(in crate::agent) fn ping_response(
        &mut self,
        request: &mut CreateResponse,
        prefix_len: usize,
        client: &mut OpenAiClient,
        stats_context: &pp_stats::RequestContext,
        cancellation: &CancellationToken,
        is_settled: &mut dyn FnMut() -> bool,
    ) -> KeepaliveTick {
        self.ping_with(
            Instant::now(),
            || ResponsePrefixGuard::new(request, prefix_len),
            |guard| pp_core::context::estimate_tokens(guard.request()).ok(),
            |guard| {
                client.keepalive_response(
                    guard.request(),
                    Some(stats_context),
                    cancellation,
                    is_settled,
                )
            },
        )
    }
}

#[allow(deprecated)]
struct CompletionPrefixGuard<'a> {
    request: &'a mut CreateChatCompletionRequest,
    tail: Vec<ChatCompletionRequestMessage>,
    max_completion_tokens: Option<u32>,
    max_tokens: Option<u32>,
}

#[allow(deprecated)]
impl<'a> CompletionPrefixGuard<'a> {
    fn new(request: &'a mut CreateChatCompletionRequest, prefix_len: usize) -> Self {
        let tail = request.messages.split_off(prefix_len);
        let max_completion_tokens = request.max_completion_tokens.replace(1);
        let max_tokens = request.max_tokens.take();
        Self {
            request,
            tail,
            max_completion_tokens,
            max_tokens,
        }
    }

    fn request(&self) -> &CreateChatCompletionRequest {
        self.request
    }
}

impl Drop for CompletionPrefixGuard<'_> {
    #[allow(deprecated)]
    fn drop(&mut self) {
        self.request.messages.append(&mut self.tail);
        self.request.max_completion_tokens = self.max_completion_tokens;
        self.request.max_tokens = self.max_tokens;
    }
}

struct ResponsePrefixGuard<'a> {
    request: &'a mut CreateResponse,
    tail: Vec<InputItem>,
    max_output_tokens: Option<u32>,
}

impl<'a> ResponsePrefixGuard<'a> {
    fn new(request: &'a mut CreateResponse, prefix_len: usize) -> Self {
        let tail = response_input(request).split_off(prefix_len);
        let max_output_tokens = request.max_output_tokens.replace(16);
        Self {
            request,
            tail,
            max_output_tokens,
        }
    }

    fn request(&self) -> &CreateResponse {
        self.request
    }
}

impl Drop for ResponsePrefixGuard<'_> {
    fn drop(&mut self) {
        response_input(self.request).append(&mut self.tail);
        self.request.max_output_tokens = self.max_output_tokens;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_openai::types::chat::{
        ChatCompletionRequestAssistantMessage, ChatCompletionRequestUserMessage,
    };
    use async_openai::types::responses::{EasyInputMessage, InputParam, Role};
    use pp_core::context::TokenUsage;

    fn usage(input_tokens: u64, cached_tokens: Option<u64>) -> TokenUsage {
        TokenUsage {
            input_tokens,
            output_tokens: 1,
            cached_tokens,
            cache_write_tokens: None,
            reasoning_tokens: None,
        }
    }

    #[test]
    fn keepalive_state_enforces_thresholds_and_circuit_breakers() {
        let base = Instant::now();
        let settings = CacheKeepaliveSettings {
            enabled: true,
            interval_seconds: 240,
            min_tokens: 4096,
            max_pings: 2,
        };

        // Disabled, 24h non-Codex retention, and small prefix skip pings; 24h on Codex stays eligible.
        let disabled = WaitKeepaliveState::new(
            CacheKeepaliveSettings {
                enabled: false,
                ..settings
            },
            base,
            Some(8000),
            None,
            None,
        );
        assert!(!disabled.is_due(base + Duration::from_secs(300)));

        let retention_24h = WaitKeepaliveState::new(
            settings,
            base,
            Some(8000),
            Some(PromptCacheRetention::Hours24),
            None,
        );
        assert!(!retention_24h.is_due(base + Duration::from_secs(300)));

        let retention_24h_codex = WaitKeepaliveState::new(
            settings,
            base,
            Some(8000),
            Some(PromptCacheRetention::Hours24),
            Some(Provider::OpenaiCodex),
        );
        assert!(retention_24h_codex.is_due(base + Duration::from_secs(240)));

        let small_prefix = WaitKeepaliveState::new(settings, base, Some(4095), None, None);
        assert!(!small_prefix.is_due(base + Duration::from_secs(300)));

        // Interval, max_pings, TransientFailure cooldown, and Aborted handling.
        let mut state = WaitKeepaliveState::new(settings, base, Some(5000), None, None);
        assert!(!state.is_due(base + Duration::from_secs(239)));
        assert!(state.is_due(base + Duration::from_secs(240)));

        assert_eq!(
            state.apply_outcome(KeepaliveOutcome::Aborted, base + Duration::from_secs(240)),
            KeepaliveTick::Idle
        );
        assert_eq!(state.pings, 0);

        assert_eq!(
            state.apply_outcome(
                KeepaliveOutcome::TransientFailure,
                base + Duration::from_secs(240)
            ),
            KeepaliveTick::Idle
        );
        assert!(!state.is_due(base + Duration::from_secs(479)));
        assert!(state.is_due(base + Duration::from_secs(480)));

        assert_eq!(
            state.apply_outcome(
                KeepaliveOutcome::Refreshed {
                    usage: Some(usage(5000, None)),
                    early_stopped: false,
                },
                base + Duration::from_secs(480),
            ),
            KeepaliveTick::Pinged { pings: 1 }
        );
        assert_eq!(
            state.apply_outcome(
                KeepaliveOutcome::Refreshed {
                    usage: Some(usage(5000, Some(4096))),
                    early_stopped: false,
                },
                base + Duration::from_secs(720),
            ),
            KeepaliveTick::Pinged { pings: 2 }
        );
        assert!(!state.is_due(base + Duration::from_secs(1200)));

        // Zero cached_tokens on full response opens circuit breaker.
        let mut zero_cache = WaitKeepaliveState::new(settings, base, Some(5000), None, None);
        assert_eq!(
            zero_cache.apply_outcome(
                KeepaliveOutcome::Refreshed {
                    usage: Some(usage(5000, Some(0))),
                    early_stopped: false,
                },
                base + Duration::from_secs(240),
            ),
            KeepaliveTick::Pinged { pings: 1 }
        );
        assert!(zero_cache.stopped);
        assert!(!zero_cache.is_due(base + Duration::from_secs(600)));

        // FatalFailure opens circuit breaker immediately.
        let mut fatal = WaitKeepaliveState::new(settings, base, Some(5000), None, None);
        assert_eq!(
            fatal.apply_outcome(
                KeepaliveOutcome::FatalFailure,
                base + Duration::from_secs(240)
            ),
            KeepaliveTick::Idle
        );
        assert!(fatal.stopped);
        assert!(!fatal.is_due(base + Duration::from_secs(600)));
    }

    #[test]
    #[allow(deprecated)]
    fn prefix_guards_truncate_and_restore_including_on_unwind() {
        let mut chat = CreateChatCompletionRequest {
            model: "gpt-5".into(),
            messages: vec![
                ChatCompletionRequestMessage::User(ChatCompletionRequestUserMessage {
                    content: "u1".into(),
                    ..Default::default()
                }),
                ChatCompletionRequestMessage::Assistant(ChatCompletionRequestAssistantMessage {
                    ..Default::default()
                }),
            ],
            max_completion_tokens: Some(4096),
            max_tokens: Some(2048),
            ..Default::default()
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let guard = CompletionPrefixGuard::new(&mut chat, 1);
            assert_eq!(guard.request().messages.len(), 1);
            assert_eq!(guard.request().max_completion_tokens, Some(1));
            assert_eq!(guard.request().max_tokens, None);
            panic!("unwind test");
        }));
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.max_completion_tokens, Some(4096));
        assert_eq!(chat.max_tokens, Some(2048));

        let mut resp = CreateResponse {
            model: Some("gpt-5".into()),
            input: InputParam::Items(vec![
                InputItem::EasyMessage(EasyInputMessage {
                    role: Role::User,
                    content: "u1".into(),
                    ..Default::default()
                }),
                InputItem::EasyMessage(EasyInputMessage {
                    role: Role::Assistant,
                    content: "a1".into(),
                    ..Default::default()
                }),
            ]),
            max_output_tokens: Some(4096),
            ..Default::default()
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let guard = ResponsePrefixGuard::new(&mut resp, 1);
            assert_eq!(
                match &guard.request().input {
                    InputParam::Items(items) => items.len(),
                    _ => unreachable!(),
                },
                1
            );
            assert_eq!(guard.request().max_output_tokens, Some(16));
            panic!("unwind test");
        }));
        assert_eq!(response_input(&mut resp).len(), 2);
        assert_eq!(resp.max_output_tokens, Some(4096));
    }
}
