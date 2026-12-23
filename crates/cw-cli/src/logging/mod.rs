//! `tracing` to stderr, at the level `<APP>_LOG` names.
//!
//! Logging is a side channel, so it never fails a command: a filter that does
//! not parse is replaced by the default, `warn`, and the reason is kept as a
//! warning for the program to show ([`Logging::warning`]). [`Logging::init`]
//! writes the warning to stderr itself and installs the subscriber; when one
//! is already installed it leaves that one in place.
//!
//! Events are plain lines in every output mode, JSON included, and nothing in
//! them is redacted: a field or a span must hold no secret.

use cw_app::Env;
use std::{fmt, io};
use tracing::{Event, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::registry::LookupSpan;

use crate::output::escape;

/// The level used when `<APP>_LOG` is unset, empty or does not parse.
pub const DEFAULT_LEVEL: &str = "warn";

/// A program's logging, resolved from the captured environment.
#[derive(Debug)]
pub struct Logging {
    filter: EnvFilter,
    warning: Option<String>,
}

impl Logging {
    /// Resolve the filter from `<APP>_LOG` in `env`, for the program named
    /// `app`. Unset, empty, or commas alone (`,`) means
    /// [`DEFAULT_LEVEL`]. Never fails: a value that is not UTF-8 or does not parse
    /// leaves the default in place and a [`Logging::warning`].
    #[must_use]
    pub fn from_env(env: &Env, app: &str) -> Self {
        let app = env.app(app);
        let name = app.var_name("LOG");
        let Some(value) = app.log() else {
            return Self::default_level(None);
        };
        let Some(spec) = value.to_str() else {
            return Self::default_level(Some(format!(
                "ignoring {name}: not valid UTF-8; logging at {DEFAULT_LEVEL}"
            )));
        };
        // A value of commas alone (`,`) parses to a filter that passes
        // nothing, not even a warning: it means the default. A segment that
        // holds anything, whitespace included, is left to the parser.
        if spec.split(',').all(str::is_empty) {
            return Self::default_level(None);
        }
        match EnvFilter::try_new(spec) {
            Ok(filter) => Self {
                filter,
                warning: None,
            },
            Err(error) => Self::default_level(Some(format!(
                "ignoring {name}={spec:?} ({error}); logging at {DEFAULT_LEVEL}"
            ))),
        }
    }

    fn default_level(warning: Option<String>) -> Self {
        Self {
            filter: EnvFilter::new(DEFAULT_LEVEL),
            warning,
        }
    }

    /// Why the variable was ignored, when it was.
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// The subscriber escapes controls in the entire event, including span fields.
    /// It writes one plain line per event with no time or target to
    /// `writer`: the process's stderr in [`Logging::init`], a buffer in a
    /// test (with `tracing::subscriber::with_default`).
    pub fn subscriber<W>(self, writer: W) -> impl tracing::Subscriber + Send + Sync + 'static
    where
        W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
    {
        tracing_subscriber::fmt()
            .with_writer(writer)
            .with_env_filter(self.filter)
            .with_ansi(false)
            .event_format(OneLine)
            .finish()
    }

    /// Write the warning, if any, to stderr, and install the subscriber on
    /// stderr for the whole process. A subscriber already installed is left
    /// in place. Never fails.
    pub fn init(self) {
        if let Some(warning) = &self.warning {
            // The one write here that bypasses tracing and the sink, by
            // design: no subscriber exists yet to carry it, and the sink is
            // built later, from flags parsed after logging starts. It goes to
            // stderr, never stdout, and is best effort.
            use std::io::Write as _;
            let _ = writeln!(io::stderr(), "warning: {}", escape(warning));
        }
        let _ = tracing::subscriber::set_global_default(self.subscriber(io::stderr));
    }
}

// Format before escaping so the message, fields and span context follow
// the same rule. Only the formatter's final newline is structural.
struct OneLine;

impl<S, N> FormatEvent<S, N> for OneLine
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        context: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut line = String::new();
        tracing_subscriber::fmt::format()
            .without_time()
            .with_target(false)
            .with_ansi(false)
            .format_event(context, Writer::new(&mut line), event)?;
        writeln!(
            writer,
            "{}",
            escape(line.strip_suffix('\n').unwrap_or(&line))
        )
    }
}
