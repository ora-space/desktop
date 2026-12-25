use std::borrow::Cow;

use agent_client_protocol_schema::v1::ContentBlock;
use ora_scheduler::DelayHandle;

/// Identifies which bounded fallback attempt woke the session actor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PollAttempt {
    First,
    Final,
}

/// Owns the non-persisted first-title acquisition for one newly attached actor.
pub(super) struct TitleAcquisition {
    window: Window,
    /// What the messages held so far, as an agent may take the beginning of one for the title.
    words: SentWords,
}

/// Whether, and how, a title is still being looked for.
enum Window {
    Disabled,
    AwaitingFirstEligiblePrompt {
        list_supported: bool,
    },
    Polling {
        list_supported: bool,
        first_handle: Option<DelayHandle>,
        final_handle: Option<DelayHandle>,
    },
    Locked,
}

impl TitleAcquisition {
    fn with(window: Window) -> Self {
        Self {
            window,
            words: SentWords::default(),
        }
    }

    /// Notes a message that goes to the agent: what is in `sent` but not in `written` is Ora's.
    /// `recorded` holds the user's words as the conversation shows them.
    pub(super) fn note_message(
        &mut self,
        sent: &[ContentBlock],
        written: &[ContentBlock],
        recorded: &[ContentBlock],
    ) {
        if self.accepts_title() {
            self.words.note(sent, written, recorded);
        }
    }

    /// The title to use when the agent reports `title`, if any.
    ///
    /// Many agents call a session by the beginning of its first message. Where that has something
    /// Ora wrote in it, the user's own words take its place, unless the session has a title already.
    pub(super) fn title_for<'a>(&self, title: &'a str, has_title: bool) -> Option<Cow<'a, str>> {
        if !self.words.include_ora(title) {
            Some(Cow::Borrowed(title))
        } else if has_title {
            None
        } else {
            self.words.title_of_user().map(Cow::Owned)
        }
    }

    /// Creates the open state used only by a newly attached Ora session.
    pub(super) fn awaiting_first_prompt(list_supported: bool) -> Self {
        Self::with(Window::AwaitingFirstEligiblePrompt { list_supported })
    }

    /// Creates the closed state used when restoring an existing session actor.
    pub(super) fn disabled() -> Self {
        Self::with(Window::Disabled)
    }

    /// Creates the closed state used after an agent switch or a completed acquisition window.
    pub(super) fn locked() -> Self {
        Self::with(Window::Locked)
    }

    /// Reports whether an ACP title update is still allowed to change persistence.
    pub(super) fn accepts_title(&self) -> bool {
        matches!(
            self.window,
            Window::AwaitingFirstEligiblePrompt { .. } | Window::Polling { .. }
        )
    }

    /// Returns whether the first eligible prompt still needs to open the polling window.
    pub(super) fn list_supported_before_prompt(&self) -> Option<bool> {
        match &self.window {
            Window::AwaitingFirstEligiblePrompt { list_supported } => Some(*list_supported),
            Window::Disabled | Window::Polling { .. } | Window::Locked => None,
        }
    }

    /// Stores scheduler handles so dropping or closing the actor cancels both pending attempts.
    pub(super) fn start_polling(
        &mut self,
        list_supported: bool,
        first_handle: Option<DelayHandle>,
        final_handle: DelayHandle,
    ) {
        if matches!(self.window, Window::AwaitingFirstEligiblePrompt { .. }) {
            self.window = Window::Polling {
                list_supported,
                first_handle,
                final_handle: Some(final_handle),
            };
        }
    }

    /// Releases the handle for a fired attempt while preserving the other scheduled attempt.
    pub(super) fn finish_attempt(&mut self, attempt: PollAttempt) {
        if let Window::Polling {
            first_handle,
            final_handle,
            ..
        } = &mut self.window
        {
            match attempt {
                PollAttempt::First => drop(first_handle.take()),
                PollAttempt::Final => drop(final_handle.take()),
            }
        }
    }

    /// Preempts one active list attempt while preserving the later fallback when possible.
    pub(super) fn preempt_attempt(&mut self, attempt: PollAttempt) {
        self.finish_attempt(attempt);
        if matches!(attempt, PollAttempt::Final) {
            self.close();
        }
    }

    /// Reports whether this attempt has an ACP list request to perform.
    pub(super) fn should_send_list(&self, attempt: PollAttempt) -> bool {
        match &self.window {
            Window::Polling {
                list_supported,
                first_handle,
                final_handle,
            } => {
                *list_supported
                    && match attempt {
                        PollAttempt::First => first_handle.is_some(),
                        PollAttempt::Final => final_handle.is_some(),
                    }
            }
            Window::Disabled | Window::AwaitingFirstEligiblePrompt { .. } | Window::Locked => false,
        }
    }

    /// Closes the acquisition window and drops every not-yet-fired scheduler handle.
    pub(super) fn close(&mut self) {
        *self = Self::locked();
    }
}

/// Longest title made of the user's words.
const USER_TITLE_CHARS: usize = 80;

/// Letters at the beginning of a text of Ora that tell it from everything else. The introduction of
/// a server project has said "The project of this session" by then.
const TELLING_CHARS: usize = 24;

/// Letters at the beginning of a text of Ora that tell it at the very end of a title, where an
/// agent has cut it.
const ENDING_CHARS: usize = 12;

/// The words of the messages of one session.
///
/// Agents join the parts of a message in their own ways and shorten what they take, so texts are
/// compared without the space between words.
#[derive(Default)]
struct SentWords {
    ora: Vec<String>,
    /// Whole messages, with the length of what the user wrote before the first text of Ora.
    messages: Vec<(String, usize)>,
    /// What the conversation shows, with single spaces between the words.
    user: Vec<String>,
}

impl SentWords {
    fn note(&mut self, sent: &[ContentBlock], written: &[ContentBlock], recorded: &[ContentBlock]) {
        let (mut message, mut before_ora) = (String::new(), None);
        for block in sent {
            let Some(text) = words(block).map(|text| without_space(&text)) else {
                continue;
            };
            if !written.contains(block) {
                before_ora.get_or_insert(message.len());
                self.ora.push(text.clone());
            }
            message.push_str(&text);
        }
        if let Some(before_ora) = before_ora {
            self.messages.push((message, before_ora));
        }
        self.user.extend(recorded.iter().filter_map(words));
    }

    /// Whether a title has something in it that Ora wrote: it is the beginning of a text of Ora,
    /// begins with a whole one, goes on into one after the user's words, or has the beginning of
    /// one anywhere. Agents may mark what they cut with dots.
    fn include_ora(&self, title: &str) -> bool {
        let title = without_space(title);
        let title = title.trim_end_matches(['.', '…']);
        if title.is_empty() {
            return false;
        }
        let goes_on = self
            .messages
            .iter()
            .any(|(message, before_ora)| title.len() > *before_ora && message.starts_with(title));
        let is_in = |text: &String| {
            text.starts_with(title)
                || title.starts_with(text.as_str())
                || text
                    .char_indices()
                    .nth(TELLING_CHARS)
                    .is_some_and(|(end, _)| title.contains(&text[..end]))
        };
        // An agent may put something of its own between the user's words and Ora's, such as the
        // name of a mentioned file, and stop soon after.
        let ends_in = |text: &String| {
            text.char_indices()
                .skip(ENDING_CHARS)
                .take_while(|(end, _)| *end <= title.len())
                .any(|(end, _)| title.ends_with(&text[..end]))
        };
        // Somebody may have written the very same.
        let is_of_user = |text: &String| without_space(text).contains(title);
        (goes_on || self.ora.iter().any(|text| is_in(text) || ends_in(text)))
            && !self.user.iter().any(is_of_user)
    }

    /// The beginning of the first message with words.
    fn title_of_user(&self) -> Option<String> {
        let text = self.user.first()?;
        let mut title: String = text.chars().take(USER_TITLE_CHARS).collect();
        if title.len() < text.len() {
            title.push('…');
        }
        Some(title)
    }
}

fn words(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Text(text) => Some(single_spaced(&text.text)),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

fn without_space(text: &str) -> String {
    text.split_whitespace().collect()
}

fn single_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::TextContent;
    use chrono_tz::UTC;
    use ora_scheduler::Scheduler;
    use pretty_assertions::assert_eq;
    use std::time::Duration;

    fn text(text: &str) -> ContentBlock {
        ContentBlock::Text(TextContent::new(text))
    }

    /// The beginning of Ora's text says nothing about the session, however the agent cuts it.
    #[test]
    fn a_title_never_comes_from_what_ora_wrote() {
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        let written = [text("[skill 1: review] fix\n the  build"), text("$HOME")];
        let mut sent = vec![text("The project of this session\nis on the server \"b\".")];
        sent.extend(written.clone());
        acquisition.note_message(&sent, &written, &[text("$review fix\n the  build")]);

        let title = |title: &'static str, has_title| {
            acquisition.title_for(title, has_title).map(Cow::into_owned)
        };
        let of_user = Some("$review fix the build".to_owned());
        for own in [
            "The project of this session is on the…",
            "The project of this session\nis on ...",
            "The project of this session is on the server \"b\". [skill 1: review] fix",
        ] {
            assert_eq!(title(own, false), of_user, "{own}");
            assert_eq!(title(own, true), None, "{own}");
        }
        for own in ["Fix the build", "$review fix", "[skill 1: review] fix"] {
            assert_eq!(title(own, true), Some(own.to_owned()));
        }
    }

    /// In a server project the user's words come first, so an agent that takes the whole message
    /// goes on into what Ora wrote, however it joins the two and wherever it stops.
    #[test]
    fn a_title_never_goes_on_into_what_ora_wrote() {
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        let written = [text("fix  the build")];
        let mut sent = written.to_vec();
        sent.push(text(
            "The project of this session\nis on the server \"b\". It is not on this computer.",
        ));
        sent.push(text("Skills of Ora that can be used on the server: review"));
        acquisition.note_message(&sent, &written, &written);

        let title =
            |title: &str, has_title| acquisition.title_for(title, has_title).map(Cow::into_owned);
        let of_user = Some("fix the build".to_owned());
        for joined in [
            "fix the build The project of this session is on the server…",
            "fix the build\n\nThe project of this",
            "fix the buildThe project of this session is on",
            "fix the build Th...",
            "Session: The project of this session is on the server",
            "fix … Skills of Ora that can be used on the server",
            "fix the build @main.rs The project of this",
        ] {
            assert_eq!(title(joined, false), of_user, "{joined}");
            assert_eq!(title(joined, true), None, "{joined}");
        }
        for own in [
            "fix the build",
            "fix the…",
            "Fix the project build",
            "fix the build @main.rs The",
        ] {
            assert_eq!(title(own, true), Some(own.to_owned()), "{own}");
        }
    }

    /// What the user wrote is theirs, also when it is what Ora writes.
    #[test]
    fn the_user_may_quote_ora() {
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        let written = [text(
            "Why \"The project of this session is on the server\"?",
        )];
        let mut sent = written.to_vec();
        sent.push(text("The project of this session is on the server \"b\"."));
        acquisition.note_message(&sent, &written, &written);
        let own = "Why \"The project of this session is on…";
        assert_eq!(
            acquisition.title_for(own, /*has_title*/ false),
            Some(Cow::Borrowed(own))
        );
    }

    #[test]
    fn a_long_message_is_cut_for_the_title() {
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        let long = [text(&"漢".repeat(200))];
        acquisition.note_message(&[text("Ora's note")], &long, &long);
        let title = acquisition.title_for("Ora's", /*has_title*/ false);
        assert_eq!(
            title.map(|title| title.chars().count()),
            Some(USER_TITLE_CHARS + 1)
        );
        // Without words of the user there is nothing to call the session by.
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        acquisition.note_message(&[text("Ora's note")], &[], &[]);
        assert_eq!(acquisition.title_for("Ora's", /*has_title*/ false), None);
    }

    /// Keeps the final list attempt alive after the first attempt has fired.
    #[tokio::test]
    async fn list_attempts_have_independent_lifetimes() {
        let scheduler = Scheduler::new(UTC);
        let first = scheduler
            .schedule_after(Duration::from_secs(60), async {})
            .expect("scheduler accepts first test handle");
        let final_handle = scheduler
            .schedule_after(Duration::from_secs(60), async {})
            .expect("scheduler accepts final test handle");
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        acquisition.start_polling(true, Some(first), final_handle);

        assert!(acquisition.should_send_list(PollAttempt::First));
        assert!(acquisition.should_send_list(PollAttempt::Final));

        acquisition.finish_attempt(PollAttempt::First);
        assert!(!acquisition.should_send_list(PollAttempt::First));
        assert!(acquisition.should_send_list(PollAttempt::Final));

        acquisition.finish_attempt(PollAttempt::Final);
        assert!(!acquisition.should_send_list(PollAttempt::Final));
        scheduler.shutdown().await;
    }

    /// Keeps an agent without session/list support in the push-only waiting window.
    #[tokio::test]
    async fn unsupported_list_does_not_poll_at_either_boundary() {
        let scheduler = Scheduler::new(UTC);
        let final_handle = scheduler
            .schedule_after(Duration::from_secs(60), async {})
            .expect("scheduler accepts final test handle");
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(false);
        acquisition.start_polling(false, None, final_handle);

        assert!(!acquisition.should_send_list(PollAttempt::First));
        assert!(!acquisition.should_send_list(PollAttempt::Final));
        scheduler.shutdown().await;
    }

    /// Keeps the final fallback alive when the first list request is preempted.
    #[tokio::test]
    async fn preempting_first_attempt_preserves_final_attempt() {
        let scheduler = Scheduler::new(UTC);
        let first = scheduler
            .schedule_after(Duration::from_secs(60), async {})
            .expect("scheduler accepts first test handle");
        let final_handle = scheduler
            .schedule_after(Duration::from_secs(60), async {})
            .expect("scheduler accepts final test handle");
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        acquisition.start_polling(true, Some(first), final_handle);

        acquisition.preempt_attempt(PollAttempt::First);

        assert!(!acquisition.should_send_list(PollAttempt::First));
        assert!(acquisition.should_send_list(PollAttempt::Final));
        scheduler.shutdown().await;
    }

    /// Locks the acquisition window when the final fallback is preempted.
    #[tokio::test]
    async fn preempting_final_attempt_locks_title() {
        let scheduler = Scheduler::new(UTC);
        let final_handle = scheduler
            .schedule_after(Duration::from_secs(60), async {})
            .expect("scheduler accepts final test handle");
        let mut acquisition = TitleAcquisition::awaiting_first_prompt(true);
        acquisition.start_polling(true, None, final_handle);

        acquisition.preempt_attempt(PollAttempt::Final);

        assert!(!acquisition.accepts_title());
        assert!(!acquisition.should_send_list(PollAttempt::Final));
        scheduler.shutdown().await;
    }
}
