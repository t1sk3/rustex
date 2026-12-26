use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{self, Child, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicI64, Ordering},
        mpsc as blocking,
    },
    thread,
};

use agent_client_protocol_schema::ProtocolVersion;
use anyhow::{Context as _, Result, anyhow};
use futures_channel::{mpsc, oneshot};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Command,
    protocol::{
        AuthMethodId, AuthenticateRequest, AuthenticateResponse, CancelNotification,
        ClientCapabilities, ContentBlock, FileSystemCapabilities, Implementation,
        InitializeRequest, InitializeResponse, ListSessionsRequest, ListSessionsResponse,
        LoadSessionRequest, LoadSessionResponse, McpServer, NewSessionRequest, NewSessionResponse,
        PromptRequest, PromptResponse, ReadTextFileRequest, ReadTextFileResponse,
        RequestPermissionRequest, RequestPermissionResponse, SessionId, SessionInfo,
        SessionNotification, WriteTextFileRequest, WriteTextFileResponse,
    },
};

/// No honest message is this large, not even one with images.
const MAX_MESSAGE: u64 = 64 * 1024 * 1024;

/// Requests that wait for an answer. `None` once the agent is gone.
type Pending = Arc<Mutex<Option<HashMap<i64, oneshot::Sender<Result<Value>>>>>>;

pub type Events = mpsc::UnboundedReceiver<Event>;

/// Something the agent tells or asks.
pub enum Event {
    Update(Box<SessionNotification>),
    Permission(
        Box<RequestPermissionRequest>,
        Reply<RequestPermissionResponse>,
    ),
    Read(ReadTextFileRequest, Reply<ReadTextFileResponse>),
    Write(WriteTextFileRequest, Reply<WriteTextFileResponse>),
    /// The agent is gone. Contains the last lines it printed.
    Stopped(String),
}

/// The agent's side said no.
#[derive(Debug)]
pub struct Refusal {
    pub code: i64,
    pub message: String,
}

impl Refusal {
    /// Whether the user has to log in to the agent first.
    pub fn needs_login(&self) -> bool {
        self.code == -32000
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// The answer to one question. Dropping it without answering refuses.
pub struct Reply<T> {
    id: Option<Value>,
    outgoing: blocking::Sender<Value>,
    answer: std::marker::PhantomData<fn(T)>,
}

impl<T: Serialize> Reply<T> {
    fn new(id: Value, outgoing: blocking::Sender<Value>) -> Self {
        Self {
            id: Some(id),
            outgoing,
            answer: std::marker::PhantomData,
        }
    }

    pub fn send(mut self, answer: &T) {
        if let (Some(id), Ok(answer)) = (self.id.take(), serde_json::to_value(answer)) {
            let message = json!({ "jsonrpc": "2.0", "id": id, "result": answer });
            self.outgoing.send(message).ok();
        }
    }
}

impl<T> Reply<T> {
    pub fn refuse(mut self, reason: &str) {
        self.send_error(reason);
    }

    fn send_error(&mut self, reason: &str) {
        if let Some(id) = self.id.take() {
            let message = json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -32603, "message": reason } });
            self.outgoing.send(message).ok();
        }
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        self.send_error("the request was dropped");
    }
}

/// An agent that is played by a test, without threads.
#[cfg(feature = "test-support")]
pub struct FakeAgent {
    messages: blocking::Receiver<Value>,
    replies: blocking::Sender<Value>,
    pending: Pending,
    events: mpsc::UnboundedSender<Event>,
}

#[cfg(feature = "test-support")]
impl FakeAgent {
    /// The next message that Ream sent.
    pub fn receive(&self) -> Option<Value> {
        self.messages.try_recv().ok()
    }

    pub fn send(&self, message: Value) {
        take_message(message, &self.replies, &self.pending, &self.events).ok();
    }

    pub fn stop(self, reason: &str) {
        lock(&self.pending).take();
        self.events
            .unbounded_send(Event::Stopped(reason.to_string()))
            .ok();
    }
}

/// A running agent. It is stopped when dropped.
pub struct Agent {
    outgoing: blocking::Sender<Value>,
    pending: Pending,
    next_id: AtomicI64,
    process: Option<Mutex<Child>>,
}

impl Agent {
    /// Starts an agent in the project folder `root`.
    pub fn start(command: &Command, root: &Path) -> Result<(Self, Events)> {
        let mut process = process::Command::new(&command.program);
        process
            .args(&command.arguments)
            .envs(&command.environment)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Agents start other programs, which have to stop with them.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut process, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut process, 0x0800_0000); // no console window
        let mut process = process
            .spawn()
            .with_context(|| format!("starting {}", command.program.display()))?;
        let input = process.stdout.take().context("no output pipe")?;
        let output = process.stdin.take().context("no input pipe")?;
        let errors = process.stderr.take().context("no error pipe")?;
        let (mut agent, events) = Self::connect(input, output, errors);
        agent.process = Some(Mutex::new(process));
        Ok((agent, events))
    }

    /// Talks to an agent over any streams.
    pub fn connect(
        input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
        errors: impl Read + Send + 'static,
    ) -> (Self, Events) {
        let (outgoing, messages) = blocking::channel::<Value>();
        let (events, receiver) = mpsc::unbounded();
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let last_lines = thread::spawn(move || last_lines(errors));
        thread::spawn({
            let replies = outgoing.clone();
            let pending = pending.clone();
            move || {
                let result = read_messages(input, &replies, &pending, &events);
                // Dropping the waiting senders tells everyone that waits.
                lock(&pending).take();
                let reason = match result {
                    Ok(()) => last_lines.join().unwrap_or_default(),
                    Err(error) => format!("{error:#}"),
                };
                events.unbounded_send(Event::Stopped(reason)).ok();
            }
        });
        thread::spawn(move || write_messages(output, &messages).ok());
        let agent = Self {
            outgoing,
            pending,
            next_id: AtomicI64::new(0),
            process: None,
        };
        (agent, receiver)
    }

    #[cfg(feature = "test-support")]
    pub fn fake() -> (Self, Events, FakeAgent) {
        let (outgoing, messages) = blocking::channel();
        let (events, receiver) = mpsc::unbounded();
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let fake = FakeAgent {
            messages,
            replies: outgoing.clone(),
            pending: pending.clone(),
            events,
        };
        let agent = Self {
            outgoing,
            pending,
            next_id: AtomicI64::new(0),
            process: None,
        };
        (agent, receiver, fake)
    }

    pub fn initialize(&self) -> impl Future<Output = Result<InitializeResponse>> + use<> {
        let files = FileSystemCapabilities::new()
            .read_text_file(true)
            .write_text_file(true);
        let request = InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(ClientCapabilities::new().fs(files))
            .client_info(Implementation::new("ream", env!("CARGO_PKG_VERSION")).title("Ream"));
        let answer = self.ask::<InitializeResponse, _>("initialize", &request);
        async move {
            let answer = answer.await?;
            anyhow::ensure!(
                answer.protocol_version == ProtocolVersion::V1,
                "the agent speaks another version of the protocol"
            );
            Ok(answer)
        }
    }

    /// Lets the agent log in by its own means, such as a browser window.
    pub fn authenticate(
        &self,
        method: AuthMethodId,
    ) -> impl Future<Output = Result<AuthenticateResponse>> + use<> {
        self.ask("authenticate", &AuthenticateRequest::new(method))
    }

    pub fn new_session(
        &self,
        root: &Path,
        tools: Vec<McpServer>,
    ) -> impl Future<Output = Result<NewSessionResponse>> + use<> {
        let request = NewSessionRequest::new(root).mcp_servers(tools);
        self.ask("session/new", &request)
    }

    /// The agent's latest conversations about the project, newest first.
    pub fn sessions(&self, root: &Path) -> impl Future<Output = Result<Vec<SessionInfo>>> + use<> {
        let root = root.to_path_buf();
        let request = ListSessionsRequest::new().cwd(root.clone());
        let answer = self.ask::<ListSessionsResponse, _>("session/list", &request);
        async move {
            let mut sessions = answer.await?.sessions;
            sessions.retain(|it| it.cwd == root);
            sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            Ok(sessions)
        }
    }

    /// Continues an earlier conversation. The agent first repeats it as events.
    pub fn load_session(
        &self,
        session: SessionId,
        root: &Path,
        tools: Vec<McpServer>,
    ) -> impl Future<Output = Result<LoadSessionResponse>> + use<> {
        let request = LoadSessionRequest::new(session, root).mcp_servers(tools);
        self.ask("session/load", &request)
    }

    /// Resolves when the agent has finished its turn.
    pub fn prompt(
        &self,
        session: SessionId,
        prompt: Vec<ContentBlock>,
    ) -> impl Future<Output = Result<PromptResponse>> + use<> {
        self.ask("session/prompt", &PromptRequest::new(session, prompt))
    }

    /// Asks the agent to end its turn. The prompt still resolves.
    pub fn cancel(&self, session: SessionId) {
        if let Ok(parameters) = serde_json::to_value(CancelNotification::new(session)) {
            self.outgoing
                .send(json!({ "jsonrpc": "2.0", "method": "session/cancel",
                    "params": parameters }))
                .ok();
        }
    }

    fn ask<T: DeserializeOwned, P: Serialize>(
        &self,
        method: &'static str,
        parameters: &P,
    ) -> impl Future<Output = Result<T>> + use<T, P> {
        let (sender, answer) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match (
            serde_json::to_value(parameters),
            lock(&self.pending).as_mut(),
        ) {
            (Ok(parameters), Some(pending)) => {
                pending.insert(id, sender);
                self.outgoing
                    .send(json!({ "jsonrpc": "2.0", "id": id, "method": method,
                        "params": parameters }))
                    .ok();
            }
            (Err(error), _) => {
                sender.send(Err(error.into())).ok();
            }
            (_, None) => drop(sender),
        }
        async move {
            let answer = answer.await.context("the agent stopped")??;
            // Some answers are empty, and agents differ in how they say so.
            let answer = if answer.is_null() { json!({}) } else { answer };
            serde_json::from_value(answer)
                .with_context(|| format!("the agent's answer to {method} is not valid"))
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let Some(process) = self.process.take() else {
            return;
        };
        let mut process = process.into_inner().unwrap_or_else(PoisonError::into_inner);
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            // After it was waited for, the number could belong to another one.
            if matches!(process.try_wait(), Ok(None))
                && let Some(group) = Pid::from_raw(process.id().cast_signed())
            {
                kill_process_group(group, Signal::TERM).ok();
            }
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(
            &mut process::Command::new("taskkill"),
            0x0800_0000, // no console window
        )
        .args(["/T", "/F", "/PID", &process.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok();
        // Gives it a moment to clean up without holding up the window.
        thread::spawn(move || {
            for _ in 0..20 {
                if !matches!(process.try_wait(), Ok(None)) {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(100));
            }
            process.kill().ok();
            process.wait().ok();
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads until the stream ends, so that the agent never blocks on it.
fn last_lines(errors: impl Read) -> String {
    let mut lines = VecDeque::new();
    let mut errors = BufReader::new(errors);
    let mut line = Vec::new();
    while let Ok(1..) = errors.read_until(b'\n', &mut line) {
        if lines.len() == 5 {
            lines.pop_front();
        }
        lines.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
        line.clear();
    }
    Vec::from(lines).join("\n")
}

fn write_messages(mut output: impl Write, messages: &blocking::Receiver<Value>) -> Result<()> {
    for message in messages {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        output.write_all(&line)?;
        output.flush()?;
    }
    Ok(())
}

fn read_messages(
    input: impl Read,
    replies: &blocking::Sender<Value>,
    pending: &Pending,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<()> {
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    loop {
        line.clear();
        let length = (&mut input)
            .take(MAX_MESSAGE)
            .read_until(b'\n', &mut line)?;
        if length == 0 {
            return Ok(());
        }
        anyhow::ensure!((length as u64) < MAX_MESSAGE, "a message that is too long");
        // Some agents print other things in between.
        if let Ok(message) = serde_json::from_slice(&line) {
            take_message(message, replies, pending, events)?;
        }
    }
}

fn take_message(
    mut message: Value,
    replies: &blocking::Sender<Value>,
    pending: &Pending,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<()> {
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str);
    match (method.map(str::to_owned), id) {
        (Some(method), id) => {
            let parameters = message["params"].take();
            if let Some(event) = to_event(&method, id, parameters, replies) {
                events.unbounded_send(event)?;
            }
        }
        (None, Some(id)) => {
            let waiting = id
                .as_i64()
                .and_then(|id| lock(pending).as_mut()?.remove(&id));
            if let Some(waiting) = waiting {
                waiting.send(to_result(&mut message)).ok();
            }
        }
        (None, None) => {}
    }
    Ok(())
}

fn to_result(message: &mut Value) -> Result<Value> {
    let Some(error) = message.get("error") else {
        return Ok(message["result"].take());
    };
    let mut text = error["message"]
        .as_str()
        .unwrap_or("unknown error")
        .to_string();
    // The useful part is often only here.
    if let Some(details) = error["data"]["details"].as_str().or(error["data"].as_str()) {
        text = format!("{text}: {details}");
    }
    Err(anyhow!(Refusal {
        code: error["code"].as_i64().unwrap_or_default(),
        message: text,
    }))
}

/// Refuses what cannot be understood, so that the agent does not wait for it.
fn to_event(
    method: &str,
    id: Option<Value>,
    parameters: Value,
    replies: &blocking::Sender<Value>,
) -> Option<Event> {
    let Some(id) = id else {
        // Unknown kinds of updates are skipped; newer agents may send them.
        return match method {
            "session/update" => serde_json::from_value(parameters)
                .ok()
                .map(|update| Event::Update(Box::new(update))),
            _ => None,
        };
    };
    let failed = match method {
        "session/request_permission" => match serde_json::from_value(parameters) {
            Ok(request) => {
                let reply = Reply::new(id, replies.clone());
                return Some(Event::Permission(Box::new(request), reply));
            }
            Err(error) => error,
        },
        "fs/read_text_file" => match serde_json::from_value(parameters) {
            Ok(request) => return Some(Event::Read(request, Reply::new(id, replies.clone()))),
            Err(error) => error,
        },
        "fs/write_text_file" => match serde_json::from_value(parameters) {
            Ok(request) => return Some(Event::Write(request, Reply::new(id, replies.clone()))),
            Err(error) => error,
        },
        _ => {
            let error = json!({ "code": -32601, "message": "not supported" });
            let message = json!({ "jsonrpc": "2.0", "id": id, "error": error });
            replies.send(message).ok();
            return None;
        }
    };
    let error = json!({ "code": -32602, "message": failed.to_string() });
    replies
        .send(json!({ "jsonrpc": "2.0", "id": id, "error": error }))
        .ok();
    None
}

#[cfg(test)]
mod tests {
    use std::io::{PipeReader, PipeWriter, empty, pipe};

    use futures_executor::{block_on, block_on_stream};

    use super::*;

    struct Script {
        input: BufReader<PipeReader>,
        output: PipeWriter,
    }

    impl Script {
        fn receive(&mut self) -> Value {
            let mut line = String::new();
            self.input.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn send(&mut self, message: &Value) {
            writeln!(self.output, "{message}").unwrap();
        }

        fn answer(&mut self, request: &Value, result: &Value) {
            self.send(&json!({ "id": request["id"], "result": result }));
        }
    }

    fn connect(serve: impl FnOnce(Script) + Send + 'static) -> (Agent, Events) {
        let (client_input, output) = pipe().unwrap();
        let (input, client_output) = pipe().unwrap();
        let input = BufReader::new(input);
        thread::spawn(move || serve(Script { input, output }));
        Agent::connect(client_input, client_output, empty())
    }

    #[test]
    fn runs_a_turn_with_questions() {
        let root = std::env::temp_dir();
        let file = root.join("a.tex");
        let question = json!({ "sessionId": "s", "path": file });
        let (agent, events) = connect(move |mut agent| {
            let request = agent.receive();
            assert_eq!(request["params"]["protocolVersion"], 1);
            assert_eq!(
                request["params"]["clientCapabilities"]["fs"]["readTextFile"],
                true
            );
            agent.answer(&request, &json!({ "protocolVersion": 1 }));
            let request = agent.receive();
            assert_eq!(request["method"], "session/new");
            agent.answer(&request, &json!({ "sessionId": "s" }));

            let prompt = agent.receive();
            assert_eq!(prompt["params"]["prompt"][0]["text"], "Fix it");
            // Neither noise nor unknown updates may end the connection.
            agent.output.write_all(b"starting up...\n").unwrap();
            agent.send(&json!({ "method": "session/update", "params": {
                "sessionId": "s", "update": { "sessionUpdate": "from_the_future" } } }));
            agent.send(
                &json!({ "method": "session/update", "params": { "sessionId": "s",
                "update": { "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Reading" } } } }),
            );
            agent.send(&json!({ "id": "q1", "method": "fs/read_text_file", "params": question }));
            let reply = agent.receive();
            assert_eq!(
                (&reply["id"], &reply["result"]["content"]),
                (&json!("q1"), &json!("text"))
            );
            agent.send(&json!({ "id": 2, "method": "fs/read_text_file", "params": question }));
            assert_eq!(agent.receive()["error"]["message"], "no");
            agent.send(&json!({ "id": 3, "method": "terminal/create", "params": {} }));
            assert_eq!(agent.receive()["error"]["code"], -32601);
            agent.answer(&prompt, &json!({ "stopReason": "end_turn" }));
        });
        block_on(agent.initialize()).unwrap();
        let session = block_on(agent.new_session(&root, Vec::new()))
            .unwrap()
            .session_id;
        let turn = agent.prompt(session, vec!["Fix it".into()]);

        let mut events = block_on_stream(events);
        assert!(matches!(events.next(), Some(Event::Update(_))));
        let Some(Event::Read(request, reply)) = events.next() else {
            panic!("no question");
        };
        assert_eq!(request.path, file);
        reply.send(&ReadTextFileResponse::new("text"));
        let Some(Event::Read(_, reply)) = events.next() else {
            panic!("no question");
        };
        reply.refuse("no");
        block_on(turn).unwrap();
        assert!(matches!(events.next(), Some(Event::Stopped(_))));
        assert!(block_on(agent.initialize()).is_err());
    }

    #[test]
    fn tells_a_missing_login_from_other_errors() {
        let (agent, _events) = connect(|mut agent| {
            let request = agent.receive();
            agent.send(&json!({ "id": request["id"], "error": {
                "code": -32000, "message": "Authentication required" } }));
            let request = agent.receive();
            agent.send(&json!({ "id": request["id"], "error": {
                "code": -32603, "message": "Internal error",
                "data": { "details": "no credit" } } }));
        });
        let refusal = |error: anyhow::Error| error.downcast::<Refusal>().unwrap();
        let first = refusal(block_on(agent.new_session(Path::new("/"), Vec::new())).unwrap_err());
        assert!(first.needs_login());
        let second = refusal(block_on(agent.new_session(Path::new("/"), Vec::new())).unwrap_err());
        assert!(!second.needs_login());
        assert_eq!(second.message, "Internal error: no credit");
    }
}
