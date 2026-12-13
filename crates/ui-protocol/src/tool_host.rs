use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{Display, Formatter};

use buffa::Message;

pub mod executor;
pub mod host;

use crate::wire::host_msg::Kind as HostKind;
use crate::wire::runner_msg::Kind as RunnerKind;
use crate::wire::tool_result::Outcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMsg {
    ListTools,
    CallTool {
        id: u64,
        name: String,
        input_json: String,
    },
    CancelCall {
        id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerMsg {
    Tools(Vec<ToolInfo>),
    Result { id: u64, outcome: CallOutcome },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    Output(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Malformed(buffa::DecodeError),
    NoKind,
    NoOutcome,
}

impl Display for DecodeError {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Malformed(error) => write!(f, "malformed message: {error}"),
            Self::NoKind => f.write_str("the message is of no kind this version knows"),
            Self::NoOutcome => f.write_str("the tool result has neither output nor error"),
        }
    }
}

impl core::error::Error for DecodeError {}

impl From<buffa::DecodeError> for DecodeError {
    fn from(error: buffa::DecodeError) -> Self {
        Self::Malformed(error)
    }
}

impl HostMsg {
    pub fn encode(self) -> Vec<u8> {
        let kind = Some(self.into());
        crate::wire::HostMsg { kind }.encode_to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let message = crate::wire::HostMsg::decode_from_slice(bytes)?;
        Ok(message.kind.ok_or(DecodeError::NoKind)?.into())
    }
}

impl RunnerMsg {
    pub fn encode(self) -> Vec<u8> {
        let kind = Some(self.into());
        crate::wire::RunnerMsg { kind }.encode_to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let message = crate::wire::RunnerMsg::decode_from_slice(bytes)?;
        message.kind.ok_or(DecodeError::NoKind)?.try_into()
    }
}

impl From<HostMsg> for HostKind {
    fn from(message: HostMsg) -> Self {
        match message {
            HostMsg::ListTools => Self::ListTools(crate::wire::ListTools {}),
            HostMsg::CallTool {
                id,
                name,
                input_json,
            } => Self::CallTool(crate::wire::CallTool {
                id,
                name,
                input_json,
            }),
            HostMsg::CancelCall { id } => Self::CancelCall(crate::wire::CancelCall { id }),
        }
    }
}

impl From<HostKind> for HostMsg {
    fn from(kind: HostKind) -> Self {
        match kind {
            HostKind::ListTools(_) => Self::ListTools,
            HostKind::CallTool(call) => Self::CallTool {
                id: call.id,
                name: call.name,
                input_json: call.input_json,
            },
            HostKind::CancelCall(cancel) => Self::CancelCall { id: cancel.id },
        }
    }
}

impl From<RunnerMsg> for RunnerKind {
    fn from(message: RunnerMsg) -> Self {
        match message {
            RunnerMsg::Tools(tools) => Self::Tools(crate::wire::ToolList {
                tools: tools.into_iter().map(Into::into).collect(),
            }),
            RunnerMsg::Result { id, outcome } => Self::Result(crate::wire::ToolResult {
                id,
                outcome: Some(outcome.into()),
            }),
        }
    }
}

impl TryFrom<RunnerKind> for RunnerMsg {
    type Error = DecodeError;

    fn try_from(kind: RunnerKind) -> Result<Self, DecodeError> {
        Ok(match kind {
            RunnerKind::Tools(list) => {
                Self::Tools(list.tools.into_iter().map(Into::into).collect())
            }
            RunnerKind::Result(result) => Self::Result {
                id: result.id,
                outcome: result.outcome.ok_or(DecodeError::NoOutcome)?.into(),
            },
        })
    }
}

impl From<ToolInfo> for crate::wire::ToolInfo {
    fn from(info: ToolInfo) -> Self {
        Self {
            name: info.name,
            description: info.description,
            input_schema_json: info.input_schema_json,
        }
    }
}

impl From<crate::wire::ToolInfo> for ToolInfo {
    fn from(info: crate::wire::ToolInfo) -> Self {
        Self {
            name: info.name,
            description: info.description,
            input_schema_json: info.input_schema_json,
        }
    }
}

impl From<CallOutcome> for Outcome {
    fn from(outcome: CallOutcome) -> Self {
        match outcome {
            CallOutcome::Output(text) => Self::Output(text),
            CallOutcome::Error(text) => Self::Error(text),
        }
    }
}

impl From<Outcome> for CallOutcome {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Output(text) => Self::Output(text),
            Outcome::Error(text) => Self::Error(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn round_trip_host(message: HostMsg) {
        assert_eq!(HostMsg::decode(&message.clone().encode()), Ok(message));
    }

    fn round_trip_runner(message: RunnerMsg) {
        assert_eq!(RunnerMsg::decode(&message.clone().encode()), Ok(message));
    }

    #[test]
    fn list_tools_wire_format() {
        assert_eq!(HostMsg::ListTools.encode(), [0x0a, 0x00]);
    }

    #[test]
    fn cancel_call_wire_format() {
        assert_eq!(
            HostMsg::CancelCall { id: 7 }.encode(),
            [0x1a, 0x02, 0x08, 0x07]
        );
    }

    #[test]
    fn output_result_wire_format() {
        let message = RunnerMsg::Result {
            id: 1,
            outcome: CallOutcome::Output("x".into()),
        };
        assert_eq!(message.encode(), [0x12, 0x05, 0x08, 0x01, 0x12, 0x01, b'x']);
    }

    #[test]
    fn host_messages_round_trip() {
        round_trip_host(HostMsg::ListTools);
        round_trip_host(HostMsg::CancelCall { id: u64::MAX });
        round_trip_host(HostMsg::CallTool {
            id: 3,
            name: "get_time".into(),
            input_json: "{\"a\":1}".into(),
        });
    }

    #[test]
    fn runner_messages_round_trip() {
        round_trip_runner(RunnerMsg::Tools(vec![]));
        round_trip_runner(RunnerMsg::Tools(vec![ToolInfo {
            name: "get_time".into(),
            description: "Time".into(),
            input_schema_json: "{}".into(),
        }]));
        round_trip_runner(RunnerMsg::Result {
            id: 2,
            outcome: CallOutcome::Output("ok".into()),
        });
        round_trip_runner(RunnerMsg::Result {
            id: 2,
            outcome: CallOutcome::Error("boom".into()),
        });
    }

    #[test]
    fn an_empty_message_has_no_kind() {
        assert_eq!(HostMsg::decode(&[]), Err(DecodeError::NoKind));
        assert_eq!(RunnerMsg::decode(&[]), Err(DecodeError::NoKind));
    }

    #[test]
    fn a_result_without_outcome_is_refused() {
        let bytes = [0x12, 0x02, 0x08, 0x01];
        assert_eq!(RunnerMsg::decode(&bytes), Err(DecodeError::NoOutcome));
    }

    #[test]
    fn garbage_is_malformed() {
        assert!(matches!(
            HostMsg::decode(&[0xff]),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn errors_are_described() {
        use alloc::string::ToString;
        assert!(DecodeError::NoKind.to_string().contains("no kind"));
        assert!(DecodeError::NoOutcome.to_string().contains("neither"));
        let malformed = HostMsg::decode(&[0xff]).unwrap_err();
        assert!(malformed.to_string().starts_with("malformed message"));
    }
}
