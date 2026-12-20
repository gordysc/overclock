//! The schema between the engine and a worker: commands to the worker and events from it.
//!
//! To add a message, add an enum variant and a fixture in `contracts/worker`. The compiler then
//! asks for the target generation of the message.

use serde::{Deserialize, Serialize};

use crate::ids::{BootId, CaptureId, RequestId, RuntimeCookie, StartId, TargetId, UnknownCode};
use crate::message::{Envelope, InvalidMessageError};
use crate::sequence::{Sequence, SequenceRange};
use crate::units::{
    Count, FiniteValue, InvalidNumberError, MAX_JSON_INTEGER, MonotonicNanos, RelativeNanos,
    TargetGeneration, TimeoutMillis, Unit, UtcNanos, integer_type,
};
use crate::version::{Capabilities, ProtocolVersion};

/// The version of this schema.
pub const VERSION: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };

integer_type!(
    /// Names a frame in the dictionary of one capture.
    FrameId,
    0,
    MAX_JSON_INTEGER
);
integer_type!(
    /// Names a stack in the dictionary of one capture.
    StackId,
    0,
    MAX_JSON_INTEGER
);
integer_type!(
    /// The operating system ID of a thread. The system can use it again after the thread ends.
    ThreadId,
    0,
    MAX_JSON_INTEGER
);
integer_type!(
    /// The operating system ID of a process. The system can use it again after the process ends, so
    /// only a [`ProcessIdentity`] names one process.
    ProcessId,
    1,
    2_147_483_647
);

/// A message from the engine to a worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandEnvelope {
    /// The events that answer this command repeat the ID.
    pub request_id: RequestId,
    /// The position of this message on the connection.
    pub sequence: Sequence,
    /// The time that the worker has to answer.
    pub timeout_ms: TimeoutMillis,
    /// The command.
    pub command: Command,
}

/// A message from a worker to the engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// The position of this message on the connection.
    pub sequence: Sequence,
    /// The command that this event answers, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<RequestId>,
    /// The event.
    pub event: Event,
}

/// What the engine can ask. The `type` field holds the variant name in snake case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Opens the connection with the capabilities of the engine. It is the first command.
    Hello(Capabilities),
    /// Asks for the .NET processes that the engine can select.
    Enumerate(Enumerate),
    /// Attaches the worker to one process.
    Bind(Bind),
    /// Stops one session. A session that already stopped is not an error.
    Stop(Stop),
    /// Closes all sessions and then the worker. The application continues.
    Shutdown,
}

/// What a worker can report. The `type` field holds the variant name in snake case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Answers the hello command with the capabilities of the worker.
    Hello(Capabilities),
    /// Answers the enumerate command.
    Enumerated(Enumerated),
    /// The worker attached to a target.
    Bound(Bound),
    /// The counter values of one interval.
    Counters(Counters),
    /// The state of a capture that still runs.
    Progress(Progress),
    /// Frames and stacks that later sample blocks refer to.
    Dictionary(Dictionary),
    /// A batch of samples.
    SampleBlock(SampleBlock),
    /// The worker dropped messages.
    Gap(Gap),
    /// A session ended and no more data follows from it.
    Finished(Finished),
    /// Something failed.
    Fault(Fault),
}

/// Names the processes to examine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enumerate {
    /// The only process to examine. Absent when the worker must find the processes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<ProcessId>,
}

/// Names the process to attach to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bind {
    /// The target that the engine selected.
    pub target_id: TargetId,
    /// The generation that the engine gave to the target.
    pub generation: TargetGeneration,
    /// The process of the target. The worker refuses a different process with the same PID.
    pub process: ProcessIdentity,
    /// The runtime instance of the target. Absent when the engine does not know it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_cookie: Option<RuntimeCookie>,
}

/// Names one process on one machine. A later process with the same PID has a different start or boot.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessIdentity {
    /// The boot that the process belongs to.
    pub boot_id: BootId,
    /// The operating system ID of the process.
    pub pid: ProcessId,
    /// The start of the process.
    pub start_id: StartId,
}

/// Names the session to stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    /// The generation that the engine means.
    pub generation: TargetGeneration,
    /// The session to stop.
    pub session: Session,
}

/// A worker has at most one watch session and one capture session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Session {
    /// The live counters.
    Watch,
    /// A recording.
    Capture {
        /// The capture that the recording belongs to.
        capture_id: CaptureId,
    },
}

/// One moment on two clocks. It converts the monotonic times of a session to UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockAnchor {
    /// The time on the monotonic clock.
    pub monotonic: MonotonicNanos,
    /// The time on the UTC clock.
    pub utc: UtcNanos,
    /// The largest possible distance between the two reads.
    pub uncertainty_ns: RelativeNanos,
}

/// The processes that the worker found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enumerated {
    /// The live processes of the same user. No process of Overclock is in the list.
    pub processes: Vec<DiscoveredProcess>,
    /// The number of processes that the worker found but did not list, because of its limit.
    pub omitted: Count,
}

/// One process that the worker found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredProcess {
    /// The identity of the process.
    pub process: ProcessIdentity,
    /// A name for a person. The process controls it, so never use it as an identity.
    pub name: String,
    /// The answer of the runtime, or the reason that there is none.
    pub probe: Probe,
}

/// Tells whether the worker can attach to a process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Probe {
    /// The runtime answered and the worker supports it.
    Ready {
        /// The runtime version that the process reported.
        runtime_version: String,
        /// The runtime instance that answered.
        runtime_cookie: RuntimeCookie,
    },
    /// The worker cannot attach now.
    Unavailable {
        /// The stable code. Programs use this field only.
        code: FaultCode,
        /// Text for a person, without private data from the target.
        message: String,
    },
}

/// The identity of the process that the worker attached to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bound {
    /// The target that the engine selected.
    pub target_id: TargetId,
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The runtime version that the process reported.
    pub runtime_version: String,
    /// The runtime instance that the worker attached to.
    pub runtime_cookie: RuntimeCookie,
    /// The clocks when the worker attached.
    pub anchor: ClockAnchor,
}

/// The counter values of one interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Counters {
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The start of the interval.
    pub start: MonotonicNanos,
    /// The measured length of the interval, not the requested one.
    pub duration_ns: RelativeNanos,
    /// The counters.
    pub counters: Vec<Counter>,
}

/// One counter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Counter {
    /// The provider and the name of the counter.
    pub metric: String,
    /// The unit of the value.
    pub unit: Unit,
    /// The value, or the reason that there is none.
    pub reading: Reading,
}

/// A counter value with its validity. A missing value is never a zero.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "validity", rename_all = "snake_case")]
pub enum Reading {
    /// The value is correct for the interval.
    Valid {
        /// The value in the unit of the counter.
        value: FiniteValue,
    },
    /// The counter started again in the interval, so a difference has no meaning.
    Reset,
    /// The runtime did not report the counter.
    Unavailable,
}

/// The state of a capture that still runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The capture.
    pub capture_id: CaptureId,
    /// The current phase.
    pub phase: Phase,
    /// The time since the recording started.
    pub elapsed_ns: RelativeNanos,
}

/// The phases of a capture in the worker, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// The runtime records the workload.
    Recording,
    /// The session stops and the runtime sends the method names.
    Draining,
    /// The worker decodes the trace.
    Indexing,
}

/// Frames and stacks of one capture. A capture can have many dictionaries.
///
/// The IDs in each list increase and the parent of a stack has a lower ID. Parent chains therefore
/// always end, even when they cross messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dictionary {
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The capture that owns the IDs.
    pub capture_id: CaptureId,
    /// The new frames.
    pub frames: Vec<Frame>,
    /// The new stacks.
    pub stacks: Vec<Stack>,
}

/// A method in a stack. An absent field means that the worker could not resolve it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    /// The ID of this frame.
    pub id: FrameId,
    /// The full name of the method.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// The name of the module that contains the method.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The build of the module, as the GUID in its metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_version: Option<String>,
    /// The metadata token of the method in that build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method_token: Option<u32>,
}

/// A stack: one frame and the stack of its callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stack {
    /// The ID of this stack.
    pub id: StackId,
    /// The stack of the caller. A root frame has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<StackId>,
    /// The method at the top of this stack.
    pub frame: FrameId,
}

/// A batch of samples in columns. Entry `n` of each column describes sample `n`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleBlock {
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The capture that the samples belong to.
    pub capture_id: CaptureId,
    /// The time that the offsets count from.
    pub start: MonotonicNanos,
    /// The unit of the weights.
    pub weight_unit: Unit,
    /// The time of each sample. The values never decrease.
    pub offsets_ns: Vec<RelativeNanos>,
    /// The thread of each sample.
    pub threads: Vec<ThreadId>,
    /// The stack of each sample.
    pub stacks: Vec<StackId>,
    /// The weight of each sample.
    pub weights: Vec<Count>,
}

/// Messages that the worker dropped. It comes directly after the last dropped message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// The dropped messages.
    pub missing: SequenceRange,
    /// The cause.
    pub reason: GapReason,
}

/// The reason that a worker dropped messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    /// The engine did not read fast enough and the bounded queue was full.
    QueueFull,
}

/// The end of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finished {
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The session that ended.
    pub session: Session,
    /// The completeness of the data.
    pub outcome: Outcome,
    /// The clocks when the collection started.
    pub start: ClockAnchor,
    /// The clocks when the collection stopped.
    pub end: ClockAnchor,
    /// The events that the runtime lost. Absent when the number is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events_lost: Option<Count>,
}

/// The completeness of the data of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The session has all data.
    Complete,
    /// Some data is missing.
    Partial,
}

/// A failure. It ends no session by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    /// The stable code. Programs use this field only.
    pub code: FaultCode,
    /// Text for a person, without private data from the target.
    pub message: String,
    /// The generation of the target. Absent when the fault is not about a bound target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<TargetGeneration>,
}

/// The stable codes of a [`Fault`] and of an unavailable [`Probe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultCode {
    /// The process ended.
    TargetExited,
    /// The process has no diagnostics endpoint that the worker can find.
    DiagnosticsDisabledOrUnavailable,
    /// The operating system refused access to the process.
    AccessDenied,
    /// The process belongs to Overclock, which never profiles itself.
    TargetExcluded,
    /// The worker does not support the runtime of the process.
    RuntimeUnsupported,
    /// The runtime refused another session.
    SessionBusy,
    /// The message has the wrong schema or an unsupported major version.
    IncompatibleProtocol,
    /// The worker does not know the command.
    UnknownCommand,
    /// The command is not valid.
    InvalidCommand,
    /// The command names a different generation of the target.
    GenerationMismatch,
    /// The timeout of the command ended first.
    TimedOut,
    /// The worker has a defect.
    Internal,
    /// A code that this version does not know. `untagged` makes serde try it last.
    #[serde(untagged)]
    Unknown(UnknownCode),
}

/// The message is about a process that the receiver is not bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the message is for generation {} and not {}", received.get(), bound.get())]
pub struct GenerationMismatchError {
    /// The generation of the receiver.
    pub bound: TargetGeneration,
    /// The generation in the message.
    pub received: TargetGeneration,
}

/// Accepts a message for the `bound` generation and a message that is not about a target.
///
/// `received` is the result of [`Command::generation`] or [`Event::generation`].
///
/// # Errors
///
/// Returns an error when the message is for another generation.
pub fn check_generation(
    bound: TargetGeneration,
    received: Option<TargetGeneration>,
) -> Result<(), GenerationMismatchError> {
    match received {
        Some(received) if received != bound => Err(GenerationMismatchError { bound, received }),
        _ => Ok(()),
    }
}

// The matches below have no `_` arm, so a new variant does not compile without a decision.
impl Command {
    /// Returns the target generation of the command, if it is about a bound target.
    pub fn generation(&self) -> Option<TargetGeneration> {
        match self {
            Self::Hello(_) | Self::Enumerate(_) | Self::Shutdown => None,
            Self::Bind(bind) => Some(bind.generation),
            Self::Stop(stop) => Some(stop.generation),
        }
    }
}

impl Event {
    /// Returns the target generation of the event, if it is about a bound target.
    pub fn generation(&self) -> Option<TargetGeneration> {
        match self {
            Self::Hello(_) | Self::Enumerated(_) | Self::Gap(_) => None,
            Self::Bound(bound) => Some(bound.generation),
            Self::Counters(counters) => Some(counters.generation),
            Self::Progress(progress) => Some(progress.generation),
            Self::Dictionary(dictionary) => Some(dictionary.generation),
            Self::SampleBlock(block) => Some(block.generation),
            Self::Finished(finished) => Some(finished.generation),
            Self::Fault(fault) => fault.generation,
        }
    }
}

impl Envelope for CommandEnvelope {
    const SCHEMA: &'static str = "worker";
    const MAJOR: u32 = VERSION.major;
    const MESSAGE_FIELD: &'static str = "command";
    type Message = Command;

    fn validate(&self) -> Result<(), InvalidMessageError> {
        // No command has a rule between its fields.
        Ok(())
    }
}

impl Envelope for EventEnvelope {
    const SCHEMA: &'static str = "worker";
    const MAJOR: u32 = VERSION.major;
    const MESSAGE_FIELD: &'static str = "event";
    type Message = Event;

    fn validate(&self) -> Result<(), InvalidMessageError> {
        match &self.event {
            Event::Dictionary(dictionary) => dictionary.validate(),
            Event::SampleBlock(block) => block.validate(),
            Event::Gap(gap) => require(
                gap.missing.first <= gap.missing.last,
                "the gap ends before it starts",
            ),
            Event::Finished(finished) => require(
                finished.start.monotonic <= finished.end.monotonic,
                "the session ends before it starts",
            ),
            _ => Ok(()),
        }
    }
}

/// Returns an error with `rule` when the condition is false.
fn require(condition: bool, rule: &'static str) -> Result<(), InvalidMessageError> {
    condition.then_some(()).ok_or(InvalidMessageError(rule))
}

impl Dictionary {
    /// Checks the order of the IDs.
    ///
    /// # Errors
    ///
    /// Returns the first rule that the dictionary breaks.
    pub fn validate(&self) -> Result<(), InvalidMessageError> {
        require(
            self.frames.is_sorted_by(|left, right| left.id < right.id),
            "the frame IDs do not increase",
        )?;
        require(
            self.stacks.is_sorted_by(|left, right| left.id < right.id),
            "the stack IDs do not increase",
        )?;
        require(
            self.stacks
                .iter()
                .all(|stack| stack.parent < Some(stack.id)),
            "the parent of a stack does not have a lower ID",
        )
    }
}

impl SampleBlock {
    /// Checks the columns.
    ///
    /// # Errors
    ///
    /// Returns the first rule that the block breaks.
    pub fn validate(&self) -> Result<(), InvalidMessageError> {
        let samples = self.offsets_ns.len();
        require(
            [self.threads.len(), self.stacks.len(), self.weights.len()] == [samples; 3],
            "the sample columns have different lengths",
        )?;
        require(self.offsets_ns.is_sorted(), "the sample offsets decrease")?;
        let last = self.offsets_ns.last();
        require(
            last.is_none_or(|last| self.start.checked_add(*last).is_some()),
            "a sample is later than the clock can be",
        )
    }
}
