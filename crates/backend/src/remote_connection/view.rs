//! What the interface sees of a connection.

use ora_contracts::{
    RemoteConnectionDependent as DependentView, RemoteConnectionFailure, RemoteConnectionState,
    RemoteConnectionStep as Step, RemoteCredentialNotice, RemoteFailureReason as Reason,
    RemoteLoginMethod, RemoteLogoutCleanup, RemotePrompt, RemotePromptKind, RemoteServer,
    RemoteTestOutcome, RemoteTestStep, TestRemoteConnectionResponse,
};
use ora_domain::{RemoteConnection, RemoteConnectionDependent, RemoteCredential, RemoteLogin};
use ora_remote::{
    ConnectFailure, ConnectionState, ConnectionStatus, CredentialNotice, HelperLink, LoginDemand,
    LoginFailure, LoginStep, PreparationFailure, PreparationStep, QuestionKind, RejectedAnswer,
    StorageProblem, UnreachableReason, UnusableKey,
};
use ora_remote_protocol::LogoutCleanup;

use super::person::OpenQuestion;

/// The steps of a test in the order they run.
const STEPS: [Step; 6] = [
    Step::CheckConfig,
    Step::Reach,
    Step::HostKey,
    Step::Login,
    Step::CheckSystem,
    Step::PrepareHelper,
];

/// Combines the stored connection with what it is doing now.
pub(super) fn connection(
    stored: RemoteConnection,
    status: ConnectionStatus,
    question: Option<OpenQuestion>,
) -> ora_contracts::RemoteConnection {
    ora_contracts::RemoteConnection {
        id: stored.id.to_string(),
        name: stored.name,
        host: stored.address.host,
        port: stored.address.port,
        user: stored.user,
        login: login(stored.login),
        ssh_program: stored.ssh_program,
        credential_saved: stored.credential == RemoteCredential::Saved,
        state: state(status.state),
        prompt: question.map(prompt),
        notice: status.notice.map(|notice| match notice {
            CredentialNotice::NotRemembered(_) => RemoteCredentialNotice::NotRemembered,
            CredentialNotice::NotRemoved(_) => RemoteCredentialNotice::NotRemoved,
        }),
    }
}

fn login(login: RemoteLogin) -> RemoteLoginMethod {
    match login {
        RemoteLogin::Password => RemoteLoginMethod::Password,
        RemoteLogin::AutomaticKey => RemoteLoginMethod::AutomaticKey,
        RemoteLogin::KeyFile { path } => RemoteLoginMethod::KeyFile { path },
    }
}

fn prompt(open: OpenQuestion) -> RemotePrompt {
    RemotePrompt {
        id: open.id,
        kind: match open.question.kind {
            QuestionKind::HostKey {
                key_kind,
                fingerprint,
            } => RemotePromptKind::HostKey {
                key_kind,
                fingerprint,
            },
            QuestionKind::Password => RemotePromptKind::Password,
            QuestionKind::Passphrase => RemotePromptKind::Passphrase,
            QuestionKind::Other => RemotePromptKind::Other,
        },
        text: open.question.text,
        can_remember: open.can_remember,
    }
}

fn state(state: ConnectionState) -> RemoteConnectionState {
    match state {
        ConnectionState::Disconnected => RemoteConnectionState::Disconnected,
        ConnectionState::Connecting => RemoteConnectionState::Connecting,
        ConnectionState::AwaitingInput => RemoteConnectionState::AwaitingInput,
        ConnectionState::Preparing => RemoteConnectionState::Preparing,
        ConnectionState::Connected(link) => RemoteConnectionState::Connected {
            server: server(&link),
        },
        ConnectionState::Reconnecting { last } => RemoteConnectionState::Reconnecting {
            failure: last.as_ref().map(failure),
        },
        ConnectionState::LoginRequired(LoginDemand::Input) => {
            RemoteConnectionState::LoginRequired { failure: None }
        }
        ConnectionState::LoginRequired(LoginDemand::Rejected(answer)) => {
            RemoteConnectionState::LoginRequired {
                failure: Some(failure(&LoginFailure::Rejected(answer).into())),
            }
        }
        ConnectionState::Failed(reason) => RemoteConnectionState::Failed {
            failure: failure(&reason),
        },
    }
}

pub(super) fn server(link: &HelperLink) -> RemoteServer {
    let server = &link.ready().server;
    RemoteServer {
        architecture: server.architecture.clone(),
        kernel: server.kernel.clone(),
        user: server.user.clone(),
        home: server.home.as_str().to_owned(),
        private_directory: server.private_directory.as_str().to_owned(),
        logout_cleanup: match server.logout_cleanup {
            LogoutCleanup::EndsProcesses => RemoteLogoutCleanup::EndsProcesses,
            LogoutCleanup::KeepsProcesses => RemoteLogoutCleanup::KeepsProcesses,
            LogoutCleanup::Unknown => RemoteLogoutCleanup::Unknown,
        },
        login_output: link.login_output().to_owned(),
    }
}

pub(super) fn dependent(dependent: RemoteConnectionDependent) -> DependentView {
    match dependent {
        RemoteConnectionDependent::Project { id, name } => DependentView::Project {
            id: id.to_string(),
            name,
        },
        RemoteConnectionDependent::Session {
            id,
            title,
            project_id,
            project_name,
        } => DependentView::Session {
            id: id.to_string(),
            title,
            project_id: project_id.to_string(),
            project_name,
        },
    }
}

/// Lists every step with how far it came.
pub(super) fn test(result: Result<HelperLink, ConnectFailure>) -> TestRemoteConnectionResponse {
    let failure = result.as_ref().err().map(failure);
    let failed = failure
        .as_ref()
        .and_then(|failure| STEPS.iter().position(|step| *step == failure.step))
        .unwrap_or(STEPS.len());
    let steps = STEPS
        .into_iter()
        .enumerate()
        .map(|(index, step)| RemoteTestStep {
            step,
            outcome: match index.cmp(&failed) {
                std::cmp::Ordering::Less => RemoteTestOutcome::Passed,
                std::cmp::Ordering::Equal => RemoteTestOutcome::Failed,
                std::cmp::Ordering::Greater => RemoteTestOutcome::NotReached,
            },
        })
        .collect();
    TestRemoteConnectionResponse {
        steps,
        failure,
        server: result.ok().as_ref().map(server),
    }
}

pub(super) fn failure(failure: &ConnectFailure) -> RemoteConnectionFailure {
    let (step, (reason, detail)) = match failure {
        ConnectFailure::Login(login) => (
            match login.step() {
                LoginStep::CheckConfig => Step::CheckConfig,
                LoginStep::Reach => Step::Reach,
                LoginStep::HostKey => Step::HostKey,
                LoginStep::Login => Step::Login,
            },
            login_reason(login),
        ),
        ConnectFailure::Preparation(preparation) => (
            match preparation.step() {
                PreparationStep::System => Step::CheckSystem,
                PreparationStep::Helper => Step::PrepareHelper,
            },
            preparation_reason(preparation),
        ),
    };
    RemoteConnectionFailure {
        step,
        reason,
        detail: detail.filter(|detail| !detail.is_empty()),
        temporary: failure.is_temporary(),
    }
}

fn login_reason(failure: &LoginFailure) -> (Reason, Option<String>) {
    let detailed = |reason, detail: &String| (reason, Some(detail.clone()));
    match failure {
        LoginFailure::SshUnavailable { detail } => detailed(Reason::SshUnavailable, detail),
        LoginFailure::ConfigUnreadable { detail } => detailed(Reason::ConfigUnreadable, detail),
        LoginFailure::ProxyConfigured(_) => (Reason::ProxyConfigured, None),
        LoginFailure::AskpassUnavailable { detail } => detailed(Reason::AskpassUnavailable, detail),
        LoginFailure::Internal { detail } => detailed(Reason::Internal, detail),
        LoginFailure::Unreachable { reason, detail } => detailed(
            match reason {
                UnreachableReason::UnknownHost => Reason::UnknownHost,
                UnreachableReason::Refused => Reason::ConnectionRefused,
                UnreachableReason::TimedOut => Reason::ConnectionTimedOut,
                UnreachableReason::Other => Reason::Unreachable,
            },
            detail,
        ),
        LoginFailure::Interrupted { detail, .. } => detailed(Reason::Interrupted, detail),
        LoginFailure::PasswordUnjudged { detail } => detailed(Reason::PasswordUnjudged, detail),
        LoginFailure::HostKeyChanged => (Reason::HostKeyChanged, None),
        LoginFailure::HostKeyLost => (Reason::HostKeyLost, None),
        LoginFailure::Rejected(answer) => (
            match answer {
                RejectedAnswer::Password => Reason::PasswordRejected,
                RejectedAnswer::Passphrase => Reason::PassphraseRejected,
                RejectedAnswer::Other => Reason::AnswerRejected,
            },
            None,
        ),
        LoginFailure::MethodNotOffered { offered } => detailed(Reason::MethodNotOffered, offered),
        LoginFailure::KeyNotAccepted => (Reason::KeyNotAccepted, None),
        LoginFailure::KeyUnusable(problem) => (
            match problem {
                UnusableKey::NotFound => Reason::KeyNotFound,
                UnusableKey::OpenPermissions => Reason::KeyPermissions,
                UnusableKey::UnknownFormat => Reason::KeyFormat,
            },
            None,
        ),
        LoginFailure::FurtherVerification => (Reason::FurtherVerification, None),
        LoginFailure::InputRequired => (Reason::InputRequired, None),
        LoginFailure::Cancelled { .. } => (Reason::Cancelled, None),
    }
}

fn preparation_reason(failure: &PreparationFailure) -> (Reason, Option<String>) {
    let detailed = |reason, detail: &String| (reason, Some(detail.clone()));
    match failure {
        PreparationFailure::UnsupportedSystem {
            system,
            architecture,
        } => (
            Reason::UnsupportedSystem,
            Some(format!("{system} {architecture}")),
        ),
        PreparationFailure::LoginScriptStuck { output } => {
            detailed(Reason::LoginScriptStuck, output)
        }
        PreparationFailure::LoginScriptEnded { output } => {
            detailed(Reason::LoginScriptEnded, output)
        }
        PreparationFailure::ToolMissing { name } => detailed(Reason::ToolMissing, name),
        PreparationFailure::Storage { problem, detail } => detailed(
            match problem {
                StorageProblem::NoSpace => Reason::NoSpace,
                StorageProblem::NotPermitted => Reason::NotPermitted,
                StorageProblem::Other => Reason::StorageFailed,
            },
            detail,
        ),
        PreparationFailure::Damaged => (Reason::UploadDamaged, None),
        PreparationFailure::NotExecutable { detail } => detailed(Reason::NotExecutable, detail),
        PreparationFailure::LockFailed { detail } => detailed(Reason::LockFailed, detail),
        PreparationFailure::Incompatible => (Reason::HelperIncompatible, None),
        PreparationFailure::HelperFailed { detail } => detailed(Reason::HelperFailed, detail),
        PreparationFailure::TimedOut => (Reason::PreparationTimedOut, None),
        PreparationFailure::Interrupted { detail } => detailed(Reason::Interrupted, detail),
        PreparationFailure::TakeoverBusy => (Reason::TakeoverBusy, None),
    }
}
