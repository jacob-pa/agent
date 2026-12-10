use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;

use serde_json::Value;

use crate::config::AgentConfig;
use crate::conversation::{Message, ToolSpec, with_user_messages_joined};
use crate::model::{EventSink, Model, Response};
use crate::platform::credentials::Credential;
use crate::transport::{ApiRequest, StreamDecoder, Transport};

// What sets one provider's HTTP API apart; everything else about calling a model is shared.
pub trait Api: 'static {
    type Decoder: StreamDecoder;
    fn path(config: &AgentConfig) -> String;
    fn headers(config: &AgentConfig) -> Vec<(String, String)>;
    fn auth_header(credential: Credential) -> (String, String);
    fn body(config: &AgentConfig, messages: &[Message], tools: &[ToolSpec]) -> Value;
}

pub struct ApiModel<A> {
    transport: Transport,
    config: AgentConfig,
    api: PhantomData<fn() -> A>,
}

impl<A: Api> ApiModel<A> {
    pub fn new(transport: Transport, config: AgentConfig) -> Self {
        Self {
            transport,
            config,
            api: PhantomData,
        }
    }

    pub fn boxed(config: AgentConfig, transport: Transport) -> Box<dyn Model> {
        Box::new(Self::new(transport, config))
    }

    fn request(&self, messages: &[Message], tools: &[ToolSpec]) -> ApiRequest {
        ApiRequest {
            url: self.url(),
            headers: A::headers(&self.config),
            auth_header: A::auth_header,
            body: A::body(&self.config, &with_user_messages_joined(messages), tools),
        }
    }

    fn url(&self) -> String {
        let base = self.config.api_base().trim_end_matches('/');
        format!("{base}{}", A::path(&self.config))
    }
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<A: Api> Model for ApiModel<A> {
    async fn stream(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        events: &dyn EventSink,
    ) -> anyhow::Result<Response> {
        let request = self.request(messages, tools);
        self.transport.stream::<A::Decoder>(&request, events).await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::test_agent_config;
    use crate::model::{StopReason, StreamEvent};
    use crate::transport::testing::{RecordingSink, ScriptedHttp, streaming, transport};

    struct TestApi;

    #[derive(Default)]
    struct EndAtOnce;

    impl StreamDecoder for EndAtOnce {
        fn decode(&mut self, payload: &str) -> anyhow::Result<Vec<StreamEvent>> {
            Ok(alloc::vec![StreamEvent::Delta(payload.into())])
        }

        fn is_done(&self) -> bool {
            false
        }

        fn finish(self) -> anyhow::Result<Response> {
            Ok(Response {
                content: Vec::new(),
                stop_reason: Some(StopReason::EndTurn),
            })
        }
    }

    impl Api for TestApi {
        type Decoder = EndAtOnce;

        fn path(config: &AgentConfig) -> String {
            format!("/models/{}", config.model)
        }

        fn headers(_config: &AgentConfig) -> Vec<(String, String)> {
            alloc::vec![("version".into(), "1".into())]
        }

        fn auth_header(credential: Credential) -> (String, String) {
            let (Credential::ApiKey(secret) | Credential::Bearer(secret)) = credential;
            ("auth".into(), secret)
        }

        fn body(config: &AgentConfig, messages: &[Message], _tools: &[ToolSpec]) -> Value {
            json!({"model": config.model, "messages": messages.len()})
        }
    }

    fn config(api_base: &str) -> AgentConfig {
        AgentConfig {
            api_base: Some(api_base.into()),
            ..test_agent_config()
        }
    }

    async fn stream(http: &ScriptedHttp, config: AgentConfig) -> Vec<StreamEvent> {
        let model = ApiModel::<TestApi>::boxed(config, transport(http));
        let sink = RecordingSink::default();
        let response = model.stream(&[Message::user_text("hi")], &[], &sink).await;
        assert_eq!(response.unwrap().stop_reason, Some(StopReason::EndTurn));
        sink.events()
    }

    #[tokio::test]
    async fn posts_the_apis_request_and_decodes_with_its_decoder() {
        let http = ScriptedHttp::replying([streaming("data: x\n\n")]);
        let events = stream(&http, config("https://api.test")).await;
        assert_eq!(events, [StreamEvent::Delta("x".into())]);
        let request = http.requests().remove(0);
        assert_eq!(request.url, "https://api.test/models/test-model");
        assert_eq!(
            request.headers,
            [
                ("version".into(), "1".into()),
                ("auth".into(), "key".into())
            ]
        );
        assert_eq!(request.body, json!({"model": "test-model", "messages": 1}));
    }

    #[tokio::test]
    async fn the_api_sees_consecutive_user_messages_as_one() {
        let http = ScriptedHttp::replying([streaming("")]);
        let model = ApiModel::<TestApi>::boxed(config("https://api.test"), transport(&http));
        let messages = [Message::user_text("a"), Message::user_text("b")];
        let sink = RecordingSink::default();
        model.stream(&messages, &[], &sink).await.unwrap();
        assert_eq!(http.requests()[0].body["messages"], 1);
    }

    #[tokio::test]
    async fn url_trims_trailing_slashes_from_the_api_base() {
        let http = ScriptedHttp::replying([streaming("")]);
        stream(&http, config("http://h//")).await;
        assert_eq!(http.requests()[0].url, "http://h/models/test-model");
    }
}
