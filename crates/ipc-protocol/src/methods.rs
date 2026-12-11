use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    AddBatchParams, AddParams, ComputeDigestParams, ErrorBody, GetParams, HelloParams, IdsParams, ListParams,
    ProbeParams, RefreshUrlParams, RemoveParams, ResolveParams, Role, SetModeParams, SettingsPatch,
    ShutdownParams, TopicsParams, UpdateParams,
};

/// Method names as they appear on the wire.
pub mod method {
    pub const ENGINE_HELLO: &str = "engine.hello";
    pub const ENGINE_INFO: &str = "engine.info";
    pub const ENGINE_SET_MODE: &str = "engine.set_mode";
    pub const ENGINE_SHUTDOWN: &str = "engine.shutdown";
    pub const SETTINGS_GET: &str = "settings.get";
    pub const SETTINGS_SET: &str = "settings.set";
    pub const DOWNLOADS_PROBE: &str = "downloads.probe";
    pub const DOWNLOADS_ADD: &str = "downloads.add";
    pub const DOWNLOADS_ADD_BATCH: &str = "downloads.add_batch";
    pub const DOWNLOADS_LIST: &str = "downloads.list";
    pub const DOWNLOADS_COUNTS: &str = "downloads.counts";
    pub const DOWNLOADS_GET: &str = "downloads.get";
    pub const DOWNLOADS_START: &str = "downloads.start";
    pub const DOWNLOADS_PAUSE: &str = "downloads.pause";
    pub const DOWNLOADS_RESUME: &str = "downloads.resume";
    pub const DOWNLOADS_STOP: &str = "downloads.stop";
    pub const DOWNLOADS_REMOVE: &str = "downloads.remove";
    pub const DOWNLOADS_UPDATE: &str = "downloads.update";
    pub const DOWNLOADS_RESOLVE: &str = "downloads.resolve";
    pub const DOWNLOADS_REFRESH_URL: &str = "downloads.refresh_url";
    pub const DOWNLOADS_COMPUTE_DIGEST: &str = "downloads.compute_digest";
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

/// A method that the desktop shell and the command-line client may call, and the browser bridge
/// may not.
const fn full_control(name: &'static str, params: Option<&'static str>, result: &'static str) -> MethodSpec {
    MethodSpec {
        name,
        params,
        result,
        roles: FULL_CONTROL,
    }
}

/// Every method of the protocol, in the order of docs/api.md, section 1.6.
pub const METHODS: &[MethodSpec] = &[
    MethodSpec {
        name: method::ENGINE_HELLO,
        params: Some("HelloParams"),
        result: "HelloResult",
        roles: EVERY_ROLE,
    },
    full_control(method::ENGINE_INFO, None, "EngineInfo"),
    full_control(method::ENGINE_SET_MODE, Some("SetModeParams"), "ModeChanged"),
    full_control(method::ENGINE_SHUTDOWN, Some("ShutdownParams"), "ShutdownResult"),
    full_control(method::SETTINGS_GET, None, "Settings"),
    full_control(method::SETTINGS_SET, Some("SettingsPatch"), "Settings"),
    full_control(method::DOWNLOADS_PROBE, Some("ProbeParams"), "ProbeResult"),
    full_control(method::DOWNLOADS_ADD, Some("AddParams"), "DownloadSummary"),
    full_control(
        method::DOWNLOADS_ADD_BATCH,
        Some("AddBatchParams"),
        "AddBatchResult",
    ),
    full_control(method::DOWNLOADS_LIST, Some("ListParams"), "ListResult"),
    full_control(method::DOWNLOADS_COUNTS, None, "DownloadCounts"),
    full_control(method::DOWNLOADS_GET, Some("GetParams"), "DownloadDetail"),
    full_control(method::DOWNLOADS_START, Some("IdsParams"), "IdsResult"),
    full_control(method::DOWNLOADS_PAUSE, Some("IdsParams"), "IdsResult"),
    full_control(method::DOWNLOADS_RESUME, Some("IdsParams"), "IdsResult"),
    full_control(method::DOWNLOADS_STOP, Some("IdsParams"), "IdsResult"),
    full_control(method::DOWNLOADS_REMOVE, Some("RemoveParams"), "IdsResult"),
    full_control(method::DOWNLOADS_UPDATE, Some("UpdateParams"), "DownloadSummary"),
    full_control(
        method::DOWNLOADS_RESOLVE,
        Some("ResolveParams"),
        "DownloadSummary",
    ),
    full_control(
        method::DOWNLOADS_REFRESH_URL,
        Some("RefreshUrlParams"),
        "DownloadSummary",
    ),
    full_control(
        method::DOWNLOADS_COMPUTE_DIGEST,
        Some("ComputeDigestParams"),
        "ComputedDigest",
    ),
    full_control(method::EVENTS_SUBSCRIBE, Some("TopicsParams"), "TopicsResult"),
    full_control(method::EVENTS_UNSUBSCRIBE, Some("TopicsParams"), "TopicsResult"),
];

/// True when `role` may call `method_name`. Unknown methods are never allowed.
pub fn role_allows(role: Role, method_name: &str) -> bool {
    METHODS
        .iter()
        .any(|spec| spec.name == method_name && spec.roles.contains(&role))
}

/// A request whose parameters have been decoded and validated.
///
/// `{:?}` of a command prints no address, no referrer, no user and no password: the types that
/// carry them do not print them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    EngineHello(HelloParams),
    EngineInfo,
    EngineSetMode(SetModeParams),
    EngineShutdown(ShutdownParams),
    SettingsGet,
    SettingsSet(SettingsPatch),
    DownloadsProbe(ProbeParams),
    DownloadsAdd(AddParams),
    DownloadsAddBatch(AddBatchParams),
    DownloadsList(ListParams),
    DownloadsCounts,
    DownloadsGet(GetParams),
    DownloadsStart(IdsParams),
    DownloadsPause(IdsParams),
    DownloadsResume(IdsParams),
    DownloadsStop(IdsParams),
    DownloadsRemove(RemoveParams),
    DownloadsUpdate(UpdateParams),
    DownloadsResolve(ResolveParams),
    DownloadsRefreshUrl(RefreshUrlParams),
    DownloadsComputeDigest(ComputeDigestParams),
    EventsSubscribe(TopicsParams),
    EventsUnsubscribe(TopicsParams),
}

impl Command {
    /// Decodes the parameters of `method_name`. Unknown methods and invalid parameters become the
    /// matching protocol error, so the caller never has to inspect a serde message.
    pub fn decode(method_name: &str, params: Value) -> Result<Self, ErrorBody> {
        match method_name {
            method::ENGINE_HELLO => checked(params, HelloParams::validate).map(Self::EngineHello),
            method::ENGINE_INFO => no_parameters(params).map(|()| Self::EngineInfo),
            method::ENGINE_SET_MODE => typed(params).map(Self::EngineSetMode),
            method::ENGINE_SHUTDOWN => typed(params).map(Self::EngineShutdown),
            method::SETTINGS_GET => no_parameters(params).map(|()| Self::SettingsGet),
            method::SETTINGS_SET => checked(params, SettingsPatch::validate).map(Self::SettingsSet),
            method::DOWNLOADS_PROBE => typed(params).map(Self::DownloadsProbe),
            method::DOWNLOADS_ADD => checked(params, AddParams::validate).map(Self::DownloadsAdd),
            method::DOWNLOADS_ADD_BATCH => {
                checked(params, AddBatchParams::validate).map(Self::DownloadsAddBatch)
            }
            method::DOWNLOADS_LIST => checked(params, ListParams::validate).map(Self::DownloadsList),
            method::DOWNLOADS_COUNTS => no_parameters(params).map(|()| Self::DownloadsCounts),
            method::DOWNLOADS_GET => checked(params, GetParams::validate).map(Self::DownloadsGet),
            method::DOWNLOADS_START => checked(params, IdsParams::validate).map(Self::DownloadsStart),
            method::DOWNLOADS_PAUSE => checked(params, IdsParams::validate).map(Self::DownloadsPause),
            method::DOWNLOADS_RESUME => checked(params, IdsParams::validate).map(Self::DownloadsResume),
            method::DOWNLOADS_STOP => checked(params, IdsParams::validate).map(Self::DownloadsStop),
            method::DOWNLOADS_REMOVE => checked(params, RemoveParams::validate).map(Self::DownloadsRemove),
            method::DOWNLOADS_UPDATE => checked(params, UpdateParams::validate).map(Self::DownloadsUpdate),
            method::DOWNLOADS_RESOLVE => checked(params, ResolveParams::validate).map(Self::DownloadsResolve),
            method::DOWNLOADS_REFRESH_URL => {
                checked(params, RefreshUrlParams::validate).map(Self::DownloadsRefreshUrl)
            }
            method::DOWNLOADS_COMPUTE_DIGEST => {
                checked(params, ComputeDigestParams::validate).map(Self::DownloadsComputeDigest)
            }
            method::EVENTS_SUBSCRIBE => topics(params).map(Self::EventsSubscribe),
            method::EVENTS_UNSUBSCRIBE => topics(params).map(Self::EventsUnsubscribe),
            other => Err(ErrorBody::unknown_method(other)),
        }
    }

    pub const fn method(&self) -> &'static str {
        match self {
            Self::EngineHello(_) => method::ENGINE_HELLO,
            Self::EngineInfo => method::ENGINE_INFO,
            Self::EngineSetMode(_) => method::ENGINE_SET_MODE,
            Self::EngineShutdown(_) => method::ENGINE_SHUTDOWN,
            Self::SettingsGet => method::SETTINGS_GET,
            Self::SettingsSet(_) => method::SETTINGS_SET,
            Self::DownloadsProbe(_) => method::DOWNLOADS_PROBE,
            Self::DownloadsAdd(_) => method::DOWNLOADS_ADD,
            Self::DownloadsAddBatch(_) => method::DOWNLOADS_ADD_BATCH,
            Self::DownloadsList(_) => method::DOWNLOADS_LIST,
            Self::DownloadsCounts => method::DOWNLOADS_COUNTS,
            Self::DownloadsGet(_) => method::DOWNLOADS_GET,
            Self::DownloadsStart(_) => method::DOWNLOADS_START,
            Self::DownloadsPause(_) => method::DOWNLOADS_PAUSE,
            Self::DownloadsResume(_) => method::DOWNLOADS_RESUME,
            Self::DownloadsStop(_) => method::DOWNLOADS_STOP,
            Self::DownloadsRemove(_) => method::DOWNLOADS_REMOVE,
            Self::DownloadsUpdate(_) => method::DOWNLOADS_UPDATE,
            Self::DownloadsResolve(_) => method::DOWNLOADS_RESOLVE,
            Self::DownloadsRefreshUrl(_) => method::DOWNLOADS_REFRESH_URL,
            Self::DownloadsComputeDigest(_) => method::DOWNLOADS_COMPUTE_DIGEST,
            Self::EventsSubscribe(_) => method::EVENTS_SUBSCRIBE,
            Self::EventsUnsubscribe(_) => method::EVENTS_UNSUBSCRIBE,
        }
    }
}

/// The longest text about parameters that are not taken. What is passed on of the decoder's
/// words is made of names of the protocol, so it is short by itself; this holds it to that.
const LONGEST_DECODING_ERROR: usize = 400;

fn typed<T: DeserializeOwned>(params: Value) -> Result<T, ErrorBody> {
    serde_json::from_value(params).map_err(|error| {
        let shown: String = without_what_was_sent(&error.to_string())
            .chars()
            .take(LONGEST_DECODING_ERROR)
            .collect();
        ErrorBody::bad_request(format!("invalid parameters: {shown}"))
    })
}

/// What the decoder says about parameters it does not take, without what the request said.
///
/// The decoder names the value it stumbled over: the text it found where it expected a number,
/// the word that is none of the vocabulary, the field it does not know. A request that is wrong
/// can be wrong by having a secret in the wrong place, and the refusal goes back to a client
/// that may write it to a log. So of such a message the kind of the mistake stays, and what was
/// expected, which is made of names of the protocol; what was sent is not repeated.
fn without_what_was_sent(message: &str) -> String {
    for (said_with_the_value, kind) in [
        ("invalid type: ", "invalid type"),
        ("invalid value: ", "invalid value"),
        ("unknown variant `", "unknown variant"),
        ("unknown field `", "unknown field"),
    ] {
        if let Some(rest) = message.strip_prefix(said_with_the_value) {
            // What was expected stands last, behind whatever the value was.
            return match rest.rfind(", expected ") {
                Some(at) => format!("{kind}{}", &rest[at..]),
                None => kind.to_owned(),
            };
        }
    }
    // A field that is missing or there twice is named by its name in the protocol, and the
    // words of this crate's own checks name fields and limits.
    message.to_owned()
}

/// Decodes parameters and holds them to the limits their type cannot express.
fn checked<T: DeserializeOwned>(
    params: Value,
    validate: fn(&T) -> Result<(), ErrorBody>,
) -> Result<T, ErrorBody> {
    let parsed: T = typed(params)?;
    validate(&parsed)?;
    Ok(parsed)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_decoder_says_is_passed_on_without_what_was_sent() {
        for (said, passed_on) in [
            (
                "invalid type: string \"me:secret\", expected struct Credentials",
                "invalid type, expected struct Credentials",
            ),
            (
                "invalid type: string \"a, expected b\", expected u64",
                "invalid type, expected u64",
            ),
            (
                "invalid value: integer `-1`, expected u64",
                "invalid value, expected u64",
            ),
            (
                "unknown variant `secret`, expected one of `low`, `normal`, `high`",
                "unknown variant, expected one of `low`, `normal`, `high`",
            ),
            (
                "unknown field `secret`, expected `user` or `password`",
                "unknown field, expected `user` or `password`",
            ),
            ("unknown field `secret`, there are no fields", "unknown field"),
            ("missing field `url`", "missing field `url`"),
            (
                "invalid length 3, expected a tuple of size 4",
                "invalid length 3, expected a tuple of size 4",
            ),
            (
                "an answer of the kind `rename` takes no user and no password",
                "an answer of the kind `rename` takes no user and no password",
            ),
        ] {
            assert_eq!(without_what_was_sent(said), passed_on);
        }
    }
}
