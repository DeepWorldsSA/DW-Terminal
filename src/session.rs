use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty::{self, Shell};
use alacritty_terminal::vte::ansi::Processor;
use winit::event_loop::EventLoopProxy;

pub enum UserEvent {
    Term(u64, Event),
    /// A new version was found by the update thread.
    Update(crate::update::Found),
    /// Plan usage from the usage poll thread.
    Usage(crate::usage::Usage),
    /// Title and load state of the built-in viewer.
    Viewer(crate::viewer::ViewerEvent),
    /// Conversation sync thread.
    Sync(crate::sync::SyncEvent),
    /// Sign-in form of the sync.
    SyncForm(crate::sync_form::Msg),
    /// Editor of an action.
    ActionForm(crate::action_form::Msg),
    /// Enter after an action typed its command into this tab.
    ActionEnter(u64),
    /// A form page finished loading: it can be shown.
    FormLoaded,
    /// Live view of the conversations of other PCs, and of the ones this PC runs.
    Live(crate::live::LiveEvent),
}

/// Tags every terminal event with the id of the session that produced it.
#[derive(Clone)]
pub struct Proxy {
    pub proxy: EventLoopProxy<UserEvent>,
    pub id: u64,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let _ = self.proxy.send_event(UserEvent::Term(self.id, event));
    }
}

pub struct Session {
    pub term: Arc<FairMutex<Term<Proxy>>>,
    backend: Backend,
    pub cols: usize,
    pub rows: usize,
    /// Child process id, used to pause a session.
    pub pid: Option<u32>,
}

pub fn window_size(cols: usize, rows: usize, cell_w: f32, cell_h: f32) -> WindowSize {
    WindowSize {
        num_cols: cols as u16,
        num_lines: rows as u16,
        cell_width: cell_w as u16,
        cell_height: cell_h as u16,
    }
}

enum Backend {
    Pty(EventLoopSender),
    /// Screen of a conversation that runs on another PC. `input` sends the keys typed here to it.
    Mirror {
        parser: Box<Processor>,
        proxy: Proxy,
        input: Box<dyn Fn(Vec<u8>)>,
    },
}

impl Session {
    /// A terminal with no process: `feed` draws the frames of the PC that runs the conversation.
    pub fn mirror(proxy: Proxy, cols: usize, rows: usize, input: Box<dyn Fn(Vec<u8>)>) -> Self {
        let config = Config {
            scrolling_history: 20_000,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &TermSize::new(cols, rows), proxy.clone())));
        Self {
            term,
            backend: Backend::Mirror {
                parser: Box::new(Processor::new()),
                proxy,
                input,
            },
            cols,
            rows,
            pid: None,
        }
    }

    pub fn is_mirror(&self) -> bool {
        matches!(self.backend, Backend::Mirror { .. })
    }

    /// Draws one live frame. The frame sets the size: the host's columns, the rows asked for.
    pub fn feed(&mut self, frame: &[u8]) {
        let Backend::Mirror { parser, proxy, .. } = &mut self.backend else { return };
        let Some((cols, rows, ansi)) = crate::mirror::parse(frame) else { return };
        let mut term = self.term.lock();
        if (cols, rows) != (self.cols, self.rows) {
            self.cols = cols;
            self.rows = rows;
            term.resize(TermSize::new(cols, rows));
        }
        parser.advance(&mut *term, ansi);
        drop(term);
        proxy.send_event(Event::Wakeup);
    }

    pub fn spawn(
        proxy: Proxy,
        program: String,
        args: Vec<String>,
        cols: usize,
        rows: usize,
        cell_w: f32,
        cell_h: f32,
        cwd: Option<std::path::PathBuf>,
        extra_env: Vec<(String, String)>,
    ) -> std::io::Result<Self> {
        let mut env = HashMap::from([
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("COLORTERM".to_string(), "truecolor".to_string()),
            ("TERM_PROGRAM".to_string(), "DWTerminal".to_string()),
        ]);
        env.extend(extra_env);
        let options = tty::Options {
            shell: Some(Shell::new(program, args)),
            working_directory: cwd.or_else(|| std::env::current_dir().ok()),
            drain_on_exit: false,
            env,
            #[cfg(windows)]
            escape_args: true,
        };
        let pty = tty::new(&options, window_size(cols, rows, cell_w, cell_h), 0)?;
        #[cfg(windows)]
        let pid = pty.child_watcher().pid().map(|p| p.get());
        #[cfg(unix)]
        let pid = Some(pty.child().id());
        let config = Config {
            scrolling_history: 20_000,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &TermSize::new(cols, rows), proxy.clone())));
        let event_loop = EventLoop::new(term.clone(), proxy, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();
        Ok(Self {
            term,
            backend: Backend::Pty(sender),
            cols,
            rows,
            pid,
        })
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        match &self.backend {
            Backend::Pty(sender) => {
                let _ = sender.send(Msg::Input(bytes.into()));
            }
            Backend::Mirror { input, .. } => input(bytes.into().into_owned()),
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize, cell_w: f32, cell_h: f32) {
        let Backend::Pty(sender) = &self.backend else { return };
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        let _ = sender.send(Msg::Resize(window_size(cols, rows, cell_w, cell_h)));
        self.term.lock().resize(TermSize::new(cols, rows));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Stops the I/O thread; dropping the PTY then closes ConPTY and ends the child.
        if let Backend::Pty(sender) = &self.backend {
            // A stopped child ignores the SIGHUP of the PTY drop, which then waits on it forever.
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                crate::process::set_suspended(pid, false);
            }
            let _ = sender.send(Msg::Shutdown);
        }
    }
}
