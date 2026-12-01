use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{ErrorBody, HelloParams, Role, SettingsPatch, TopicsParams};

/// Method names as they appear on the wire.
pub mod method {
    pub const ENGINE_HELLO: &str = "engine.hello";
    pub const ENGINE_INFO: &str = "engine.info";
    pub const SETTINGS_GET: &str = "settings.get";
    pub const SETTINGS_SET: &str = "settings.set";
    pub const EVENTS_SUBSCRIBE: &str = "events.subscribe";
    pub const EVENTS_UNSUBSCRIBE: &str = "events.unsubscribe";
}

/// One row of the method table: who may call a method, and the names of its parameter and result
/// types. The table drives the role check and the generated TypeScript declarations.
pub struct MethodSpec {
    pub name: &'static str,
    /// Name of the parameter type, or `None` when the method takes no parameters.
    pub params: Option<&'static str>,
    pub result: &'static str,
    pub roles: &'static [Role],
}

const FULL_CONTROL: &[Role] = &[Role::Ui, Role::Cli];
const EVERY_ROLE: &[Role] = &[Role::Ui, Role::Cli, Role::Browser];

pub const METHODS: &[MethodSpec] = &[
    MethodSpec {
        name: method::ENGINE_HELLO,
        params: Some("HelloParams"),
        result: "HelloResult",
        roles: EVERY_ROLE,
    },
    MethodSpec {
        name: method::ENGINE_INFO,
        params: None,
        result: "EngineInfo",
        roles: FULL_CONTROL,
    },
    MethodSpec {
        name: method::SETTINGS_GET,
        params: None,
        result: "Settings",
        roles: FULL_CONTROL,
    },
    MethodSpec {
        name: method::SETTINGS_SET,
        params: Some("SettingsPatch"),
        result: "Settings",
        roles: FULL_CONTROL,
    },
    MethodSpec {
        name: method::EVENTS_SUBSCRIBE,
        params: Some("TopicsParams"),
        result: "TopicsResult",
        roles: FULL_CONTROL,
    },
    MethodSpec {
        name: method::EVENTS_UNSUBSCRIBE,
        params: Some("TopicsParams"),
        result: "TopicsResult",
        roles: FULL_CONTROL,
    },
];

/// True when `role` may call `method_name`. Unknown methods are never allowed.
pub fn role_allows(role: Role, method_name: &str) -> bool {
    METHODS
        .iter()
        .any(|spec| spec.name == method_name && spec.roles.contains(&role))
}

/// A request whose parameters have been decoded and validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    EngineHello(HelloParams),
    EngineInfo,
    SettingsGet,
    SettingsSet(SettingsPatch),
    EventsSubscribe(TopicsParams),
    EventsUnsubscribe(TopicsParams),
}

impl Command {
    /// Decodes the parameters of `method_name`. Unknown methods and invalid parameters become the
    /// matching protocol error, so the caller never has to inspect a serde message.
    pub fn decode(method_name: &str, params: Value) -> Result<Self, ErrorBody> {
        match method_name {
            method::ENGINE_HELLO => {
                let hello: HelloParams = typed(params)?;
                hello.validate()?;
                Ok(Self::EngineHello(hello))
            }
            method::ENGINE_INFO => no_parameters(params).map(|()| Self::EngineInfo),
            method::SETTINGS_GET => no_parameters(params).map(|()| Self::SettingsGet),
            method::SETTINGS_SET => typed(params).map(Self::SettingsSet),
            method::EVENTS_SUBSCRIBE => topics(params).map(Self::EventsSubscribe),
            method::EVENTS_UNSUBSCRIBE => topics(params).map(Self::EventsUnsubscribe),
            other => Err(ErrorBody::unknown_method(other)),
        }
    }

    pub const fn method(&self) -> &'static str {
        match self {
            Self::EngineHello(_) => method::ENGINE_HELLO,
            Self::EngineInfo => method::ENGINE_INFO,
            Self::SettingsGet => method::SETTINGS_GET,
            Self::SettingsSet(_) => method::SETTINGS_SET,
            Self::EventsSubscribe(_) => method::EVENTS_SUBSCRIBE,
            Self::EventsUnsubscribe(_) => method::EVENTS_UNSUBSCRIBE,
        }
    }
}

fn typed<T: DeserializeOwned>(params: Value) -> Result<T, ErrorBody> {
    serde_json::from_value(params)
        .map_err(|error| ErrorBody::bad_request(format!("invalid parameters: {error}")))
}

fn topics(params: Value) -> Result<TopicsParams, ErrorBody> {
    let parsed: TopicsParams = typed(params)?;
    if parsed.topics.len() > TopicsParams::MAX_TOPICS {
        return Err(ErrorBody::bad_request("too many topics"));
    }
    Ok(parsed)
}

fn no_parameters(params: Value) -> Result<(), ErrorBody> {
    match params {
        Value::Null => Ok(()),
        Value::Object(fields) if fields.is_empty() => Ok(()),
        _ => Err(ErrorBody::bad_request("this method takes no parameters")),
    }
}
