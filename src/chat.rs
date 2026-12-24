//! One question's exchange: the provider's stream, the searches its model asked
//! for, and the rounds that follow them.
//!
//! The caller drives this from the frame tick: `poll` drains what has arrived, runs
//! a search if one is in flight, and moves on to the next provider round; `finish`
//! reports how the exchange ended.

use std::collections::VecDeque;
use std::io::Read;
use std::process::Child;

use crate::feed::Feed;
use crate::font::PanelFont;
use crate::json;
use crate::provider::{self, Call, Config, Turn};
use crate::sandbox;
use crate::search::{self, Hit};
use crate::sse::{self, Reader};
use crate::transcript::Transcript;

/// How many bytes of a failed response are kept to explain the failure.
const ERROR_BODY_KEEP: usize = 8 * 1024;

/// How much of a search reply is read before it is parsed: five hits of bounded
/// text fit many times over.
const SEARCH_BODY_KEEP: usize = 256 * 1024;

/// Provider rounds one question may take: the first, the ones its searches start,
/// and one spare so a model that over-asks still gets to answer.
const MAX_ROUNDS: usize = search::MAX_CALLS + 2;

/// What the model is told when its search budget for one answer is spent.
const SEARCH_LIMIT_NOTE: &str =
    "the web_search limit for this answer is reached: answer from what you already have";

/// How a request ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Close {
    /// The provider sent its terminator.
    Complete,
    /// The provider ended the stream without any answer text.
    Empty,
    /// The connection closed with the answer unfinished.
    Truncated(String),
    /// The request failed; the message is what the transcript shows.
    Failed(String),
}

/// One question's whole exchange: the provider rounds and the searches between them.
pub struct Request {
    config: Config,
    key: String,
    /// The search key; `None` meant no tool was declared to the model.
    exa: Option<String>,
    /// What the next round sends: the conversation, then the tool rounds so far.
    messages: Vec<Turn>,
    /// Provider rounds started so far, against `MAX_ROUNDS`.
    rounds: usize,
    /// Searches this answer has run, against `search::MAX_CALLS`.
    used: usize,
    /// The calls of the last assistant turn that still need a tool message.
    pending: VecDeque<Call>,
    /// The stream or the search in flight; `None` once the exchange has ended.
    phase: Option<Phase>,
    /// How the exchange ended, once `phase` is `None`.
    close: Option<Close>,
    /// Whether any answer text arrived in any round.
    text_seen: bool,
    /// Whether a tool round is in flight: the model asked for searches and its next
    /// answer has not started streaming. The working light stays up while it is.
    waiting: bool,
    /// Notes for the transcript under the answer, in the order they happened:
    /// failed searches first, the sources block last.
    notes: Vec<String>,
    /// Unique hits from this answer's searches, in search order.
    sources: Vec<Hit>,
}

enum Phase {
    Stream(Stream),
    Search(Search),
}

/// What one clean stream end means for the exchange.
enum StreamEnd {
    /// The model asked for tools; the exchange goes on with their results.
    Tools(Vec<Call>),
    /// No tool was asked for: the exchange is over.
    Close(Close),
}

/// What becomes of one call the model made: run its query, refuse its arguments, or
/// tell it the budget is spent.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    Search(String),
    Unusable,
    Limit,
}

fn plan(call: &Call, used: usize) -> Plan {
    if used >= search::MAX_CALLS {
        return Plan::Limit;
    }
    if call.name != search::TOOL {
        return Plan::Unusable;
    }
    let doc = json::parse(&call.arguments);
    let query = doc
        .as_ref()
        .and_then(|doc| doc.str_field("query"))
        .map(str::trim)
        .filter(|query| !query.is_empty());
    match query {
        Some(query) => Plan::Search(query.to_string()),
        None => Plan::Unusable,
    }
}

/// Add a hit to the sources unless its url is already listed.
fn keep_source(sources: &mut Vec<Hit>, hit: Hit) {
    if !sources.iter().any(|seen| seen.url == hit.url) {
        sources.push(hit);
    }
}

/// The sources block under an answer: one line per unique hit, in search order.
fn sources_note(sources: &[Hit]) -> Option<String> {
    if sources.is_empty() {
        return None;
    }
    let mut block = String::from("Sources:");
    for hit in sources {
        block.push('\n');
        block.push_str(&search::source_line(hit));
    }
    Some(block)
}

impl Request {
    /// Start an exchange for one question: the first provider round, with the search
    /// tool when there is a key for it.
    pub fn start(
        config: &Config,
        key: &str,
        exa: Option<&str>,
        turns: &[Turn],
    ) -> Result<Request, String> {
        let messages = turns.to_vec();
        let stream = Stream::start(config, key, &messages, exa.is_some())?;
        Ok(Request {
            config: config.clone(),
            key: key.to_string(),
            exa: exa.map(str::to_string),
            messages,
            rounds: 1,
            used: 0,
            pending: VecDeque::new(),
            phase: Some(Phase::Stream(stream)),
            close: None,
            text_seen: false,
            waiting: false,
            notes: Vec::new(),
            sources: Vec::new(),
        })
    }

    /// Pump what is in flight. A phase that has ended starts the next one here, so a
    /// search round costs no tick of its own to be noticed. Returns whether anything
    /// changed on screen.
    pub fn poll(&mut self, transcript: &mut Transcript, font: &PanelFont, max_w: f32) -> bool {
        let mut changed = false;
        loop {
            // Taken out while it runs: the handlers for a finished phase need `self`.
            let Some(mut phase) = self.phase.take() else {
                break;
            };
            match &mut phase {
                Phase::Stream(stream) => {
                    changed |= stream.poll(transcript, font, max_w);
                    if stream.text_seen {
                        // The answer is moving again: the tool round is over.
                        self.waiting = false;
                    }
                    if stream.running() {
                        self.phase = Some(phase);
                        break;
                    }
                    self.text_seen |= stream.text_seen;
                    let (tail, end) = stream.finish(transcript, font, max_w);
                    changed |= tail;
                    match end {
                        StreamEnd::Close(close) => {
                            self.close = Some(self.final_close(close));
                            break;
                        }
                        StreamEnd::Tools(calls) => {
                            if self.rounds >= MAX_ROUNDS {
                                // A model that keeps asking after the limit would loop
                                // requests for as long as the reader let it.
                                self.close = Some(self.final_close(Close::Failed(
                                    "the model kept asking for searches past the limit".to_string(),
                                )));
                                break;
                            }
                            // The model asked for tools: from here until its next
                            // answer text the panel is still thinking.
                            self.waiting = true;
                            self.messages.push(Turn::asked(calls.clone()));
                            self.pending.extend(calls);
                            self.advance();
                        }
                    }
                }
                Phase::Search(search) => {
                    search.poll();
                    if search.running() {
                        self.phase = Some(phase);
                        break;
                    }
                    let call_id = search.call_id.clone();
                    let outcome = search.finish();
                    self.end_search(&call_id, outcome);
                    self.advance();
                }
            }
        }
        changed
    }

    /// Take the next pending call: run it as a search, answer it without one, or,
    /// when none is left, start the next provider round.
    fn advance(&mut self) {
        while let Some(call) = self.pending.pop_front() {
            match plan(&call, self.used) {
                Plan::Limit => self
                    .messages
                    .push(Turn::answered(&call.id, SEARCH_LIMIT_NOTE)),
                Plan::Unusable => self.messages.push(Turn::answered(
                    &call.id,
                    format!(
                        "the {} call was not usable: it needs one JSON object argument \"query\"",
                        search::TOOL
                    ),
                )),
                Plan::Search(query) => {
                    let Some(key) = self.exa.as_deref() else {
                        self.messages
                            .push(Turn::answered(&call.id, "web search is not available"));
                        continue;
                    };
                    self.used += 1;
                    match Search::start(&self.config, key, &call.id, &query) {
                        Ok(search) => {
                            self.phase = Some(Phase::Search(search));
                            return;
                        }
                        Err(e) => {
                            let e = self.redact(e);
                            self.notes.push(format!("search failed: {e}"));
                            self.messages.push(Turn::answered(
                                &call.id,
                                format!("the search could not be sent: {e}"),
                            ));
                        }
                    }
                }
            }
        }
        self.rounds += 1;
        match Stream::start(&self.config, &self.key, &self.messages, self.exa.is_some()) {
            Ok(stream) => self.phase = Some(Phase::Stream(stream)),
            Err(e) => {
                self.waiting = false;
                self.close = Some(Close::Failed(e));
            }
        }
    }

    /// File one finished search: the tool message for the model, a note for the
    /// reader when it failed, the hits for the sources block when it did not.
    fn end_search(&mut self, call_id: &str, outcome: Result<Vec<Hit>, String>) {
        match outcome {
            Ok(hits) => {
                self.messages
                    .push(Turn::answered(call_id, search::tool_result(&hits)));
                for hit in hits {
                    keep_source(&mut self.sources, hit);
                }
            }
            Err(e) => {
                let e = self.redact(e);
                self.notes.push(format!("search failed: {e}"));
                self.messages
                    .push(Turn::answered(call_id, format!("the search failed: {e}")));
            }
        }
    }

    /// The closing verdict, with the sources block added after any failed search's
    /// own note. An empty last round that followed text is still an answer.
    fn final_close(&mut self, close: Close) -> Close {
        self.waiting = false;
        let close = match close {
            Close::Empty if self.text_seen => Close::Complete,
            other => other,
        };
        if let Some(note) = sources_note(&self.sources) {
            self.notes.push(note);
        }
        close
    }

    /// The search key is dropped from a reason before it goes anywhere: a service
    /// may echo what it was given, and the credential never reaches the transcript.
    fn redact(&self, reason: String) -> String {
        match self.exa.as_deref() {
            Some(key) => search::redact(reason, key),
            None => reason,
        }
    }

    /// Whether the exchange is in a tool round: the model asked for tools and its
    /// next answer has not started streaming. The panel keeps the working light up
    /// for as long as this is true.
    pub fn in_tool_round(&self) -> bool {
        self.waiting
    }

    /// True while the exchange still has a round or a search in flight.
    pub fn running(&mut self) -> bool {
        self.phase.is_some()
    }

    /// Stop the exchange where it is: the child dies, so nothing more is delivered.
    pub fn cancel(&mut self) {
        match self.phase.as_mut() {
            Some(Phase::Stream(stream)) => stream.cancel(),
            Some(Phase::Search(search)) => search.cancel(),
            None => {}
        }
        self.phase = None;
        self.waiting = false;
    }

    /// How the exchange ended. Call it once `running` is false.
    pub fn finish(&mut self) -> Close {
        self.close
            .take()
            .unwrap_or_else(|| Close::Failed("the request ended without an ending".to_string()))
    }

    /// The notes that belong under the answer: failed searches, then the sources.
    /// Taken after the transcript has closed the answer, because a note is the tail
    /// block it settles.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

/// One provider request, streaming.
struct Stream {
    child: Child,
    feed: std::sync::Arc<Feed>,
    reader: Reader,
    /// The first bytes of the response, kept for the error path only.
    head: Vec<u8>,
    /// The first failure the provider reported inside the stream.
    failed: Option<String>,
    /// Whether any answer text arrived in this round (a complete stream with none is
    /// empty).
    text_seen: bool,
    /// Whether the child has been reaped, so `Drop` never signals a reused pid.
    reaped: bool,
    /// Whether the request went through a proxy, which is what decides which hop
    /// a connect-phase timeout belongs to.
    via_proxy: bool,
    /// The tool calls this stream asked for, gathered by their index.
    calls: Vec<CallBuf>,
}

struct CallBuf {
    index: usize,
    id: String,
    name: String,
    arguments: String,
}

impl Stream {
    /// Start one provider request: a sandboxed curl, with the whole configuration
    /// (credential included) on its stdin.
    fn start(
        config: &Config,
        key: &str,
        messages: &[Turn],
        web_search: bool,
    ) -> Result<Stream, String> {
        let body = provider::request_body(
            messages,
            &config.model,
            config.instructions.as_deref(),
            web_search,
        )?;
        let mut child = sandbox::start().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "bwrap is not installed: refusing to run the request unsandboxed".to_string()
            }
            _ => format!("could not start the sandbox: {e}"),
        })?;
        let stdout = child.stdout.take().ok_or("no stdout from the sandbox")?;
        let feed = Feed::spawn(stdout);
        sandbox::write_config(&mut child, &provider::curl_config(config, key, &body))
            .map_err(|e| format!("could not hand the request to the sandbox: {e}"))?;
        Ok(Stream {
            child,
            feed,
            reader: Reader::default(),
            head: Vec::new(),
            failed: None,
            text_seen: false,
            reaped: false,
            via_proxy: config.proxy.is_some(),
            calls: Vec::new(),
        })
    }

    /// Take whatever has arrived and append it to the open answer. Returns
    /// whether anything changed on screen.
    fn poll(&mut self, transcript: &mut Transcript, font: &PanelFont, max_w: f32) -> bool {
        let bytes = self.feed.take();
        self.handle(&bytes, transcript, font, max_w)
    }

    /// Decode one batch of bytes into the transcript, once per call.
    fn handle(
        &mut self,
        bytes: &[u8],
        transcript: &mut Transcript,
        font: &PanelFont,
        max_w: f32,
    ) -> bool {
        if bytes.is_empty() {
            return false;
        }
        if self.head.len() < ERROR_BODY_KEEP {
            let room = ERROR_BODY_KEEP - self.head.len();
            self.head.extend_from_slice(&bytes[..bytes.len().min(room)]);
        }
        // One append per tick: a burst of frames must not re-lay out the answer
        // once per frame it carried.
        let mut text = String::new();
        let mut failed = false;
        for event in self.reader.push(bytes) {
            match event {
                sse::Event::Delta(delta) => {
                    // A blank answer is still an empty card; only ink counts.
                    self.text_seen |= delta.chars().any(|c| !c.is_whitespace());
                    text.push_str(&delta);
                }
                sse::Event::ToolCall(delta) => self.absorb(delta),
                sse::Event::Error(message) => {
                    // The first error is the one that explains the stream; a later
                    // one is a consequence and would only bury it.
                    self.failed.get_or_insert(message);
                    failed = true;
                }
                sse::Event::Done => {}
            }
        }
        let changed = if text.is_empty() {
            false
        } else {
            transcript.delta(&text, font, max_w)
        };
        failed || changed
    }

    /// Gather one tool-call delta into the call it belongs to, by its index.
    fn absorb(&mut self, delta: sse::ToolDelta) {
        let buf = match self.calls.iter_mut().find(|c| c.index == delta.index) {
            Some(buf) => buf,
            None => {
                self.calls.push(CallBuf {
                    index: delta.index,
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
                self.calls.last_mut().expect("just pushed")
            }
        };
        if let Some(id) = delta.id {
            buf.id = id;
        }
        if let Some(name) = delta.name {
            buf.name = name;
        }
        buf.arguments.push_str(&delta.arguments);
    }

    /// The calls the stream asked for, in index order.
    fn take_calls(&mut self) -> Vec<Call> {
        let mut bufs = std::mem::take(&mut self.calls);
        bufs.sort_by_key(|c| c.index);
        bufs.into_iter()
            .map(|c| Call {
                id: if c.id.is_empty() {
                    format!("call_{}", c.index)
                } else {
                    c.id
                },
                name: c.name,
                arguments: c.arguments,
            })
            .collect()
    }

    /// True while the child runs.
    fn running(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                // `try_wait` reaped it (or it cannot be reaped again); `Drop` must
                // not send a signal to whatever process now owns the pid.
                self.reaped = true;
                false
            }
        }
    }

    /// Stop the request: the child dies, so there is nothing left delivering an
    /// answer the panel is no longer showing.
    fn cancel(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
        self.feed.close();
        self.feed.join();
    }

    /// Reap the child and say how the stream ended, with whatever its tail added to
    /// the transcript.
    fn finish(
        &mut self,
        transcript: &mut Transcript,
        font: &PanelFont,
        max_w: f32,
    ) -> (bool, StreamEnd) {
        // Stop the reader and let it finish, then take whatever it queued after
        // the last poll: the child may have exited between the two.
        self.feed.close();
        self.feed.join();
        let tail = self.feed.take();
        let changed = self.handle(&tail, transcript, font, max_w);
        let status = self.child.wait().ok().and_then(|s| s.code());
        self.reaped = true;
        let mut stderr = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut stderr);
        }
        // Anything still buffered in the reader is an unterminated last frame.
        let outcome = self.reader.finish();
        let received_any = self.reader.received_any();
        // An error the provider sent inside the stream outranks its exit status and
        // a later `[DONE]`: that is the thing the reader can act on.
        if let Some(message) = self.failed.take() {
            return (
                changed,
                StreamEnd::Close(Close::Failed(format!(
                    "the provider reported an error: {message}"
                ))),
            );
        }
        let end = match status {
            Some(0) if outcome == sse::Outcome::Complete && !self.calls.is_empty() => {
                StreamEnd::Tools(self.take_calls())
            }
            Some(0) if outcome == sse::Outcome::Complete && self.text_seen => {
                StreamEnd::Close(Close::Complete)
            }
            Some(0) if outcome == sse::Outcome::Complete => StreamEnd::Close(Close::Empty),
            Some(0) => StreamEnd::Close(Close::Truncated(if received_any {
                "the connection closed before the answer finished".to_string()
            } else {
                "the provider sent no answer".to_string()
            })),
            Some(code) => StreamEnd::Close(Close::Failed(failure_message(
                code,
                &stderr,
                &String::from_utf8_lossy(&self.head),
                received_any,
                self.via_proxy,
            ))),
            None => StreamEnd::Close(Close::Failed(
                "the request ended without a status".to_string(),
            )),
        };
        (changed, end)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.feed.close();
        self.feed.join();
    }
}

/// One search request, running.
struct Search {
    child: Child,
    feed: std::sync::Arc<Feed>,
    /// The reply as it arrives, bounded.
    out: Vec<u8>,
    /// The call this search's tool message answers.
    call_id: String,
    reaped: bool,
    via_proxy: bool,
}

impl Search {
    /// Start one search: a sandboxed curl, with the Exa key on its stdin like the
    /// provider's.
    fn start(config: &Config, key: &str, call_id: &str, query: &str) -> Result<Search, String> {
        let body = search::request_body(query)?;
        let mut child = sandbox::start().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "bwrap is not installed: refusing to run the search unsandboxed".to_string()
            }
            _ => format!("could not start the search's sandbox: {e}"),
        })?;
        let stdout = child.stdout.take().ok_or("no stdout from the sandbox")?;
        let feed = Feed::spawn(stdout);
        sandbox::write_config(
            &mut child,
            &search::curl_config(config.proxy.as_deref(), key, &body),
        )
        .map_err(|e| format!("could not hand the search to the sandbox: {e}"))?;
        Ok(Search {
            child,
            feed,
            out: Vec::new(),
            call_id: call_id.to_string(),
            reaped: false,
            via_proxy: config.proxy.is_some(),
        })
    }

    /// Take whatever has arrived of the reply, up to the cap.
    fn poll(&mut self) {
        self.take();
    }

    fn take(&mut self) {
        let bytes = self.feed.take();
        let room = SEARCH_BODY_KEEP.saturating_sub(self.out.len());
        self.out.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    /// True while the child runs.
    fn running(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                self.reaped = true;
                false
            }
        }
    }

    fn cancel(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
        self.feed.close();
        self.feed.join();
    }

    /// Reap the child and read its reply into hits, or say why there are none.
    fn finish(&mut self) -> Result<Vec<Hit>, String> {
        self.feed.close();
        self.feed.join();
        self.take();
        let status = self.child.wait().ok().and_then(|s| s.code());
        self.reaped = true;
        let mut stderr = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut stderr);
        }
        let body = String::from_utf8_lossy(&self.out);
        match status {
            Some(0) => search::parse(&body),
            code => Err(search::failure_message(
                code,
                &stderr,
                &body,
                self.via_proxy,
            )),
        }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        self.feed.close();
        self.feed.join();
    }
}

/// Turn a curl exit status into something the person reading the panel can act
/// on, with the provider's own words where it gave any.
pub fn failure_message(
    exit: i32,
    stderr: &str,
    body: &str,
    received_any: bool,
    via_proxy: bool,
) -> String {
    if sandbox::is_sandbox_failure(stderr) {
        return sandbox::sandbox_error(stderr);
    }
    match exit {
        // 407 is the one status a proxy generates about itself, so through a proxy
        // it is that hop refusing, and "the provider refused" would name the wrong
        // one. Without a proxy there is no proxy hop to blame, so it falls through.
        22 if via_proxy && http_status(stderr) == Some(407) => match provider_message(body) {
            Some(msg) => format!("the proxy refused the request (407): {msg}"),
            None => "the proxy refused the request (407)".to_string(),
        },
        // --fail-with-body: an HTTP error status. curl puts the status in
        // stderr and the provider's explanation in the body.
        22 => {
            let status = http_status(stderr);
            let detail = provider_message(body);
            let hint = match status {
                Some(401) | Some(403) => {
                    format!(" (check {})", provider::KEY_VAR)
                }
                _ => String::new(),
            };
            match (status, detail) {
                (Some(code), Some(msg)) => {
                    format!("the provider refused the request ({code}): {msg}{hint}")
                }
                (Some(code), None) => format!("the provider refused the request ({code}){hint}"),
                (None, Some(msg)) => format!("the provider refused the request: {msg}{hint}"),
                (None, None) => "the provider refused the request".to_string(),
            }
        }
        28 if received_any => "the answer stopped arriving part way through".to_string(),
        // "Connection timed out" is the connect phase, so TCP, the proxy CONNECT
        // and TLS were all still ahead of the request: it was never sent. curl
        // says the same words whichever hop was stuck (measured), so which one to
        // name follows from whether a proxy was in the way.
        28 if stderr.contains("Connection timed out") && via_proxy => format!(
            "the request never got through the proxy ({}s without a connection)",
            provider::CONNECT_TIMEOUT_S
        ),
        28 if stderr.contains("Connection timed out") => format!(
            "the provider could not be reached within {}s",
            provider::CONNECT_TIMEOUT_S
        ),
        28 => format!(
            // Not the connect deadline: this is the stall detector (speed-time),
            // which is what fires when the request went out and nothing came back.
            "the provider sent nothing within {}s",
            provider::SPEED_TIME_S
        ),
        6 => "the provider's host name could not be resolved".to_string(),
        // The proxy is the failing hop when one is configured: every proxy claim
        // this makes is gated on that, never on the wording (curl names the proxy
        // in most of these, but a provider host may read "proxy" too).
        5 | 97 if via_proxy => proxy_failure(stderr),
        7 if via_proxy => proxy_failure(stderr),
        7 => "the provider could not be reached".to_string(),
        35 | 60 => "the provider's certificate could not be verified".to_string(),
        _ => format!(
            "the provider request failed: {}",
            curl_words(stderr, "the provider request failed")
        ),
    }
}

/// The proxy hop failed: curl's own words, with any credential removed.
fn proxy_failure(stderr: &str) -> String {
    format!(
        "the request through the proxy failed: {}",
        curl_words(stderr, "the proxy request failed")
    )
}

/// curl's first line, without its `curl: (N)` prefix and without any credential
/// a URL in it carries: curl quotes addresses in errors, and a proxy or base URL
/// may well be `scheme://user:pass@host`.
pub(crate) fn curl_words(stderr: &str, fallback: &str) -> String {
    let line = stderr
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(fallback);
    scrub_credentials(&strip_curl_prefix(line))
}

/// Drop the `user:pass@` of every URL in `text`, keeping the host. An error that
/// quotes an address must not turn its credential into a disclosed one.
fn scrub_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(scheme_end) = rest.find("://") {
        let (scheme, after) = rest.split_at(scheme_end + 3);
        out.push_str(scheme);
        // The authority runs to the first character a URL cannot hold raw there;
        // a port's colon is part of it.
        let end = after
            .find(['/', '?', '#', ' ', '\'', '"', '\\'])
            .unwrap_or(after.len());
        let (authority, tail) = after.split_at(end);
        match authority.rfind('@') {
            Some(creds) => out.push_str(&authority[creds + 1..]),
            None => out.push_str(authority),
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// The HTTP status curl reported, out of `curl: (22) The requested URL returned
/// error: 401`.
pub(crate) fn http_status(stderr: &str) -> Option<u32> {
    let at = stderr.rfind("error: ")? + "error: ".len();
    let digits: String = stderr[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// The provider's own `message` field, if the error body carried one.
fn provider_message(body: &str) -> Option<String> {
    sse::string_field(body, "message").filter(|m| !m.trim().is_empty())
}

fn strip_curl_prefix(line: &str) -> String {
    match line.find(") ") {
        Some(at) if line.starts_with("curl:") => line[at + 2..].trim().to_string(),
        _ => line.trim().to_string(),
    }
}

/// Where the text is laid out: the card's inner width. A question wraps there
/// too — one width for every block is what keeps a resize to one re-wrap.
pub fn answer_width(panel_width: u32, scale: u32) -> f32 {
    let s = scale.max(1);
    let inset = (crate::PAD + crate::render::PROMPT_GAP as u32) * s;
    panel_width.saturating_sub(inset * 2) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real exchange against the real provider. Off unless `ASIDE_LIVE=1`,
    /// because it costs a request: `ASIDE_LIVE=1 cargo test live` is the
    /// end-to-end check that runs without a compositor.
    #[test]
    fn a_live_exchange_streams_and_completes() {
        if std::env::var("ASIDE_LIVE").as_deref() != Ok("1") {
            return;
        }
        let key = provider::api_key().expect(provider::KEY_VAR);
        let font = PanelFont::load(crate::font::SIZE).expect("font");
        let mut transcript = Transcript::default();
        transcript.ask("Reply with the single word: pong", &font);
        let turns = transcript.request_turns();
        let mut request =
            Request::start(&Config::default(), &key, None, &turns).expect("the sandbox starts");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while std::time::Instant::now() < deadline {
            request.poll(&mut transcript, &font, 600.0);
            if !request.running() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let close = request.finish();
        assert_eq!(close, Close::Complete, "the answer must end with [DONE]");
        let answer: String = transcript
            .rows(crate::layout::Blocks::new(&font))
            .iter()
            .map(|r| r.text)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            answer.contains("pong"),
            "the model's words arrived: {answer}"
        );
    }

    /// The credential path that has to name the variable, against the real
    /// provider. Off unless `ASIDE_LIVE=1`.
    #[test]
    fn a_live_rejection_names_the_variable() {
        if std::env::var("ASIDE_LIVE").as_deref() != Ok("1") {
            return;
        }
        let font = PanelFont::load(crate::font::SIZE).expect("font");
        let turns = vec![provider::Turn::user("hello")];
        let mut request =
            Request::start(&Config::default(), "cc_bogus_key_000", None, &turns).expect("starts");
        let mut transcript = Transcript::default();
        transcript.ask("hello", &font);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < deadline && request.running() {
            request.poll(&mut transcript, &font, 600.0);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let close = request.finish();
        match close {
            Close::Failed(message) => {
                assert!(message.contains("401"), "{message}");
                assert!(message.contains(provider::KEY_VAR), "{message}");
            }
            other => panic!("expected a named failure, got {other:?}"),
        }
    }

    /// The body the provider sent for a bad key, captured 2026-10-17.
    const UNAUTHORIZED: &str = r#"{"error":{"message":"Invalid 'Authorization' header or token.","type":"authentication_error","code":"UNAUTHORIZED"}}"#;

    #[test]
    fn an_http_error_names_the_status_and_the_providers_words() {
        let msg = failure_message(
            22,
            "curl: (22) The requested URL returned error: 401\n",
            UNAUTHORIZED,
            false,
            false,
        );
        assert!(msg.contains("401"), "{msg}");
        assert!(
            msg.contains("Invalid 'Authorization' header or token."),
            "{msg}"
        );
        assert!(
            msg.contains(provider::KEY_VAR),
            "the fix must be named: {msg}"
        );
    }

    #[test]
    fn a_rate_limit_is_reported_with_the_providers_words() {
        let body = r#"{"error":{"message":"Rate limit exceeded, try again later","type":"rate_limit_error"}}"#;
        let msg = failure_message(
            22,
            "curl: (22) The requested URL returned error: 429\n",
            body,
            false,
            false,
        );
        assert!(
            msg.contains("429") && msg.contains("Rate limit exceeded"),
            "{msg}"
        );
    }

    #[test]
    fn a_silent_timeout_differs_from_a_stalled_stream() {
        let no_bytes = failure_message(28, "curl: (28) Operation timed out\n", "", false, false);
        let stalled = failure_message(28, "curl: (28) Operation timed out\n", "", true, false);
        assert!(no_bytes.contains("sent nothing"), "{no_bytes}");
        assert!(stalled.contains("stopped arriving"), "{stalled}");
        assert_ne!(no_bytes, stalled);
    }

    #[test]
    fn name_resolution_and_connection_failures_are_distinct() {
        assert!(
            failure_message(6, "curl: (6) Could not resolve host: x\n", "", false, false)
                .contains("could not be resolved")
        );
        assert!(
            failure_message(7, "curl: (7) Failed to connect\n", "", false, false)
                .contains("could not be reached")
        );
        assert!(
            failure_message(35, "curl: (35) TLS connect error\n", "", false, false)
                .contains("certificate")
        );
    }

    #[test]
    fn an_unknown_exit_keeps_curls_own_line_without_the_prefix() {
        let msg = failure_message(
            18,
            "curl: (18) transfer closed with outstanding read data\n",
            "",
            false,
            false,
        );
        assert!(msg.contains("transfer closed"), "{msg}");
        assert!(!msg.contains("curl:"), "{msg}");
    }

    #[test]
    fn a_sandbox_start_failure_is_named_as_such() {
        let msg = failure_message(
            1,
            "bwrap: setting up uid map: Permission denied\n",
            "",
            false,
            false,
        );
        assert!(msg.starts_with("provider request not sent:"), "{msg}");
    }

    #[test]
    fn a_proxy_failure_names_the_proxy_and_keeps_curls_words() {
        for (exit, stderr) in [
            (5, "curl: (5) Could not resolve proxy: p.example\n"),
            (
                5,
                "curl: (5) Unsupported proxy syntax in 'http://p.example:99999': Port number was not a decimal number between 0 and 65535\n",
            ),
            (
                7,
                "curl: (7) Unsupported proxy scheme for 'ftp://p.example:3128'\n",
            ),
            (
                7,
                "curl: (7) Failed to connect to api.example:443 over proxy 127.0.0.1 after 4 ms: Could not connect to server\n",
            ),
            (97, "curl: (97) CONNECT tunnel failed, response 403\n"),
        ] {
            let msg = failure_message(exit, stderr, "", false, true);
            assert!(msg.contains("proxy"), "{msg}");
            assert!(!msg.contains("provider"), "{msg}");
        }
        // A malformed address must not be reported as an unresolvable name.
        let malformed = failure_message(
            5,
            "curl: (5) Unsupported proxy syntax in 'http://p.example:99999': bad port\n",
            "",
            false,
            true,
        );
        assert!(malformed.contains("syntax"), "{malformed}");
        // With no proxy configured, curl's proxy codes are not attributed to a hop
        // that is not there: they fall through to curl's own words.
        let no_proxy = failure_message(
            5,
            "curl: (5) Could not resolve proxy: p.example\n",
            "",
            false,
            false,
        );
        assert!(no_proxy.contains("request failed"), "{no_proxy}");
        assert!(!no_proxy.contains("through the proxy"), "{no_proxy}");
    }

    #[test]
    fn a_provider_exit_7_without_a_proxy_still_names_the_provider() {
        let msg = failure_message(
            7,
            "curl: (7) Failed to connect to api.example port 443 after 30000 ms: Timeout was reached\n",
            "",
            false,
            false,
        );
        assert!(msg.contains("provider"), "{msg}");
        assert!(!msg.contains("proxy"), "{msg}");
    }

    #[test]
    fn a_quoted_url_loses_its_credential_before_it_is_shown() {
        // curl quotes addresses in its errors, and both the proxy URL and the
        // base URL may carry `user:pass@`, which must never reach the transcript.
        let msg = failure_message(
            5,
            "curl: (5) Unsupported proxy syntax in 'http://alice:hunter2@proxy.example:99999': bad port\n",
            "",
            false,
            false,
        );
        assert!(!msg.contains("hunter2") && !msg.contains("alice"), "{msg}");
        assert!(msg.contains("proxy.example:99999"), "the host stays: {msg}");
        // The catch-all arm scrubs what it echoes.
        let other = failure_message(
            3,
            "curl: (3) bad range in position 13: http://alice:hunter2@[bad\n",
            "",
            false,
            false,
        );
        assert!(!other.contains("hunter2"), "{other}");
        assert!(other.contains("http://[bad"), "{other}");
    }

    #[test]
    fn scrubbing_keeps_everything_that_is_not_a_credential() {
        assert_eq!(
            scrub_credentials("http://alice:pw@h.example:8080/x"),
            "http://h.example:8080/x"
        );
        assert_eq!(
            scrub_credentials("socks5h://a:b@h.example"),
            "socks5h://h.example"
        );
        // Every URL in the line, not just the first.
        assert_eq!(
            scrub_credentials("see http://a:b@h.example and socks5://c:d@i.example:1"),
            "see http://h.example and socks5://i.example:1"
        );
        // An `@` outside an authority is not a credential, and an IPv6 host
        // keeps its brackets.
        assert_eq!(
            scrub_credentials("http://h.example/p@th"),
            "http://h.example/p@th"
        );
        assert_eq!(
            scrub_credentials("http://a:b@[::1]:8080"),
            "http://[::1]:8080"
        );
        assert_eq!(scrub_credentials("no url here"), "no url here");
    }

    #[test]
    fn a_connect_timeout_names_the_hop_that_was_stuck() {
        // Measured: curl prints the same words whether the proxy never answered
        // CONNECT, the tunnel came up and TLS never finished, or the provider's
        // address was simply unreachable — so the hop comes from the config.
        let timed_out = "curl: (28) Connection timed out after 10001 milliseconds\n";
        let direct = failure_message(28, timed_out, "", false, false);
        assert!(direct.contains("provider"), "{direct}");
        assert!(!direct.contains("proxy"), "{direct}");

        let proxied = failure_message(28, timed_out, "", false, true);
        assert!(proxied.contains("proxy"), "{proxied}");
        assert!(!proxied.contains("provider"), "{proxied}");
        assert_ne!(direct, proxied);
    }

    #[test]
    fn a_stalled_provider_is_the_providers_fault_with_or_without_a_proxy() {
        // The connect phase finished, so the connection was up — through a proxy or
        // direct — and the silence is the far end's. curl's stall wording is the
        // same either way, so the verdict is too: the provider, never the proxy.
        let stalled = "curl: (28) Operation too slow. Less than 1 bytes/sec transferred the last 30 seconds\n";
        let expected = format!(
            "the provider sent nothing within {}s",
            provider::SPEED_TIME_S
        );
        // Direct, the case named first.
        assert_eq!(failure_message(28, stalled, "", false, false), expected);
        // And the reverse: through a proxy, where the tunnel is up and it is the
        // provider behind it that went quiet.
        assert_eq!(failure_message(28, stalled, "", false, true), expected);
        assert!(!expected.contains("proxy"), "{expected}");
        // Once bytes have arrived it is a mid-answer stall, whoever carried it.
        let mid = failure_message(28, stalled, "", true, true);
        assert!(mid.contains("stopped arriving"), "{mid}");
        assert!(!mid.contains("proxy"), "{mid}");
    }

    #[test]
    fn the_hop_comes_from_the_config_not_from_curls_words() {
        // A provider whose host merely reads "proxy" must not be mistaken for the
        // proxy hop: with no proxy configured, exit 7 is the provider's failure.
        let named_proxy = "curl: (7) Failed to connect to proxy.example port 443 after 3000 ms: Couldn't connect to server\n";
        let direct = failure_message(7, named_proxy, "", false, false);
        assert!(direct.contains("provider"), "{direct}");
        assert!(!direct.contains("proxy"), "{direct}");
        // With one configured the same code is the proxy hop, and curl's words
        // name which address it could not reach.
        let over_proxy = "curl: (7) Failed to connect to api.example:443 over proxy 127.0.0.1 after 4 ms: Could not connect to server\n";
        let proxied = failure_message(7, over_proxy, "", false, true);
        assert!(proxied.contains("proxy"), "{proxied}");
        assert!(!proxied.contains("provider"), "{proxied}");
    }

    #[test]
    fn the_provider_side_paths_stay_the_providers_through_a_proxy() {
        // DNS, certificates and HTTP statuses arrive over an established tunnel,
        // so they are the provider's whichever hop carried them.
        for (exit, stderr) in [
            (6, "curl: (6) Could not resolve host: api.example\n"),
            (35, "curl: (35) TLS connect error\n"),
            (60, "curl: (60) SSL certificate problem\n"),
        ] {
            let msg = failure_message(exit, stderr, "", false, true);
            assert!(msg.contains("provider"), "{msg}");
            assert!(!msg.contains("proxy"), "{msg}");
        }
        let refused = failure_message(
            22,
            "curl: (22) The requested URL returned error: 503\n",
            "{\"message\":\"busy\"}",
            false,
            true,
        );
        assert!(refused.contains("provider"), "{refused}");
        assert!(!refused.contains("proxy"), "{refused}");
    }

    #[test]
    fn a_407_is_the_proxys_refusal_not_the_providers() {
        let stderr = "curl: (22) The requested URL returned error: 407\n";
        let body = "{\"message\":\"proxy auth required\"}";
        let proxied = failure_message(22, stderr, body, false, true);
        assert!(proxied.contains("proxy refused"), "{proxied}");
        assert!(!proxied.contains("provider"), "{proxied}");
        // No proxy configured: there is no proxy hop to blame, so the status is
        // reported as before.
        let direct = failure_message(22, stderr, body, false, false);
        assert!(direct.contains("provider refused"), "{direct}");
    }

    #[test]
    fn no_message_ever_carries_a_credential() {
        // curl never sees the key in an argument, and nothing here echoes the
        // configuration: this asserts the shape, and the argv test covers the rest.
        let key = "user_supersecret";
        for (exit, stderr, body) in [
            (
                22,
                "curl: (22) The requested URL returned error: 401\n",
                UNAUTHORIZED,
            ),
            (28, "curl: (28) time out\n", ""),
            (7, "curl: (7) Failed to connect\n", ""),
        ] {
            let msg = failure_message(exit, stderr, body, true, false);
            assert!(!msg.contains(key), "{msg}");
            assert!(!msg.contains("Bearer"), "{msg}");
        }
    }

    #[test]
    fn the_answer_width_follows_the_window_and_the_scale() {
        let inner = 2.0 * (crate::PAD + crate::render::PROMPT_GAP as u32) as f32;
        assert_eq!(answer_width(900, 1), 900.0 - inner);
        assert_eq!(answer_width(1800, 2), 1800.0 - 2.0 * inner);
        assert_eq!(answer_width(10, 1), 0.0, "a tiny window still lays out");
    }

    /// A request whose child writes `body` to stdout, with no sandbox: these tests
    /// are about the stream's ending, not about containment.
    fn scripted(body: &str) -> Request {
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(body)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("the stub starts");
        let stdout = child.stdout.take().expect("stdout is piped");
        Request {
            config: Config::default(),
            key: String::new(),
            exa: None,
            messages: Vec::new(),
            rounds: 1,
            used: 0,
            pending: VecDeque::new(),
            phase: Some(Phase::Stream(Stream {
                child,
                feed: Feed::spawn(stdout),
                reader: Reader::default(),
                head: Vec::new(),
                failed: None,
                text_seen: false,
                reaped: false,
                via_proxy: false,
                calls: Vec::new(),
            })),
            close: None,
            text_seen: false,
            waiting: false,
            notes: Vec::new(),
            sources: Vec::new(),
        }
    }

    fn drain(request: &mut Request, transcript: &mut Transcript, font: &PanelFont) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while request.running() {
            assert!(
                std::time::Instant::now() < deadline,
                "the stub's stream ended"
            );
            request.poll(transcript, font, 400.0);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        request.poll(transcript, font, 400.0);
    }

    #[test]
    fn an_error_inside_the_stream_fails_the_exchange_and_keeps_the_text() {
        let font = PanelFont::load(crate::font::SIZE).expect("system font available");
        let mut transcript = Transcript::default();
        transcript.ask("why", &font);
        let mut request = scripted(
            r#"printf 'data: {"choices":[{"delta":{"content":"hello"}}]}\ndata: {"error":{"message":"rate limited"}}\ndata: [DONE]\n'"#,
        );
        drain(&mut request, &mut transcript, &font);
        let close = request.finish();
        match close {
            Close::Failed(message) => {
                assert!(message.contains("rate limited"), "{message}");
            }
            other => panic!("the stream's error must fail the exchange, got {other:?}"),
        }
        let rows: String = transcript
            .rows(crate::layout::Blocks::new(&font))
            .iter()
            .map(|r| r.text)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            rows.contains("hello"),
            "the text before the error stays: {rows}"
        );
    }

    #[test]
    fn a_complete_stream_with_no_text_is_empty() {
        let font = PanelFont::load(crate::font::SIZE).expect("system font available");
        let mut transcript = Transcript::default();
        transcript.ask("why", &font);
        let mut request = scripted(
            r#"printf 'data: {"choices":[{"delta":{"role":"assistant"}}]}\ndata: [DONE]\n'"#,
        );
        drain(&mut request, &mut transcript, &font);
        assert_eq!(request.finish(), Close::Empty);
    }

    /// The fifth search of one answer never reaches the service, and a call with
    /// unusable arguments never does either: both still get a tool message so the
    /// model can finish.
    #[test]
    fn a_call_past_the_limit_is_answered_not_run() {
        let call = |arguments: &str| provider::Call {
            id: "call_1".to_string(),
            name: search::TOOL.to_string(),
            arguments: arguments.to_string(),
        };
        let good = call("{\"query\":\"wayland\"}");
        assert_eq!(plan(&good, 0), Plan::Search("wayland".to_string()));
        assert_eq!(
            plan(&good, search::MAX_CALLS),
            Plan::Limit,
            "the call past the limit is not run"
        );
        assert_eq!(plan(&call("{\"query\":\"  \"}"), 0), Plan::Unusable);
        assert_eq!(plan(&call("not json"), 0), Plan::Unusable);
        assert_eq!(plan(&call("{\"q\":\"x\"}"), 0), Plan::Unusable);
        let other = provider::Call {
            name: "shell".to_string(),
            ..call("{}")
        };
        assert_eq!(plan(&other, 0), Plan::Unusable);
    }

    /// The sources block is the panel's list of what the searches found: each url
    /// once, in search order, behind a heading.
    #[test]
    fn the_sources_block_lists_each_url_once_in_search_order() {
        let hit = |url: &str, title: &str| Hit {
            title: title.to_string(),
            url: url.to_string(),
            published: String::new(),
            text: String::new(),
        };
        let mut sources = Vec::new();
        keep_source(&mut sources, hit("https://a.example/1", "A"));
        keep_source(&mut sources, hit("https://b.example/2", "B"));
        keep_source(&mut sources, hit("https://a.example/1", "A again"));
        assert_eq!(sources.len(), 2, "{sources:?}");
        assert_eq!(
            sources_note(&sources).as_deref(),
            Some("Sources:\nA - https://a.example/1\nB - https://b.example/2")
        );
        assert_eq!(sources_note(&[]), None, "no search, no block");
    }

    /// A real question that needs a search, against the real provider and the real
    /// search service. Off unless `ASIDE_LIVE=1`: it costs a request and a search.
    #[test]
    fn a_live_answer_can_search_and_list_its_sources() {
        if std::env::var("ASIDE_LIVE").as_deref() != Ok("1") {
            return;
        }
        let key = provider::api_key().expect(provider::KEY_VAR);
        let exa = search::key().expect(search::KEY_VAR);
        let config = provider::resolve(None, None, None, &[]).expect("config");
        let font = PanelFont::load(crate::font::SIZE).expect("font");
        let mut transcript = Transcript::default();
        let question = "What was the top story on Hacker News today? Use the web_search tool, then answer briefly with one source URL.";
        transcript.ask(question, &font);
        let turns = transcript.request_turns();
        let mut request =
            Request::start(&config, &key, Some(&exa), &turns).expect("the sandbox starts");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        let mut saw_tool_round = false;
        while std::time::Instant::now() < deadline && request.running() {
            request.poll(&mut transcript, &font, 600.0);
            saw_tool_round |= request.in_tool_round();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let close = request.finish();
        let notes = request.take_notes();
        assert_eq!(close, Close::Complete, "the answer must end complete");
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("Sources:") || n.starts_with("search failed:")),
            "either the searches found sources or their failure is shown: {notes:?}"
        );
        assert!(
            notes
                .iter()
                .find(|n| n.starts_with("Sources:"))
                .is_none_or(|block| block.contains("http")),
            "a source has its url: {notes:?}"
        );
        assert!(
            saw_tool_round,
            "the exchange was between rounds while the search ran"
        );
    }
}
