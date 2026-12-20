//! A worker in memory for the tests of this module.

use std::time::Duration;

use overclock_protocol::frame::{read_frame, write_frame};
use overclock_protocol::ids::RequestId;
use overclock_protocol::message::{decode, encode};
use overclock_protocol::units::Count;
use overclock_protocol::version::{Capabilities, ProtocolVersion};
use overclock_protocol::worker::{
    Command, CommandEnvelope, DiscoveredProcess, Enumerated, Event, EventEnvelope, Fault, FaultCode,
};
use tokio::io::{AsyncReadExt, DuplexStream, duplex};
use tokio::time::timeout;

use super::worker::Worker;

/// The capacity of a stream in memory. It holds the largest frame.
const PIPE_BYTES: usize = 2 << 20;

/// A time on the paused clock that is longer than every deadline of the engine.
const FOREVER: Duration = Duration::from_secs(3600);

/// Creates the answer to `enumerate`.
pub(super) fn enumerated(processes: Vec<DiscoveredProcess>) -> Event {
    let omitted = Count::new(3).expect("in range");
    Event::Enumerated(Enumerated { processes, omitted })
}

/// Creates a fault without a generation.
pub(super) fn fault(code: FaultCode) -> Event {
    Event::Fault(Fault {
        code,
        message: "Start the process again.".to_owned(),
        generation: None,
    })
}

/// Creates the hello event of a worker with the given major version.
pub(super) fn hello(major: u32) -> Event {
    Event::Hello(Capabilities {
        version: ProtocolVersion { major, minor: 9 },
        features: [].into(),
    })
}

/// Adds the length in front of a payload, also when a correct writer would refuse it.
pub(super) fn frame(payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).expect("a short payload");
    [&length.to_le_bytes()[..], payload].concat()
}

/// Wraps the event that answers the command `number` of a connection.
pub(super) fn envelope(number: u64, event: Event) -> EventEnvelope {
    EventEnvelope {
        sequence: number.try_into().expect("in range"),
        request_id: Some(RequestId::new(format!("req-{number}")).expect("a valid ID")),
        event,
    }
}

/// Converts an event to the bytes on the stream.
pub(super) fn bytes(event: &EventEnvelope) -> Vec<u8> {
    frame(&encode(event).expect("a valid event"))
}

/// The worker side of a connection in memory.
pub(super) struct Peer {
    /// The commands of the engine.
    input: DuplexStream,
    /// The events to the engine.
    pub(super) output: DuplexStream,
    /// The number of commands so far.
    commands: u64,
}

impl Peer {
    /// Reads the next command.
    pub(super) async fn receive(&mut self) -> CommandEnvelope {
        self.commands += 1;
        let payload = read_frame(&mut self.input).await.expect("a valid frame");
        let command: CommandEnvelope =
            decode(&payload.expect("a command")).expect("a valid command");
        assert_eq!(command.sequence.get(), self.commands);
        command
    }

    /// Answers the latest command.
    pub(super) async fn answer(&mut self, event: Event) {
        let payload = encode(&envelope(self.commands, event)).expect("a valid event");
        // The engine can already have closed the stream, for example after a timeout.
        let _ = write_frame(&mut self.output, &payload).await;
    }

    /// Answers hello and returns the next command.
    pub(super) async fn greet(&mut self) -> CommandEnvelope {
        let command = self.receive().await;
        assert!(matches!(command.command, Command::Hello(_)));
        self.answer(hello(1)).await;
        self.receive().await
    }

    /// Waits until the engine drops the worker. A real process is killed at that moment.
    pub(super) async fn dropped(&mut self) {
        let mut byte = [0; 1];
        let read = timeout(FOREVER, self.input.read(&mut byte)).await;
        let read = read.expect("the engine keeps the worker");
        assert_eq!(read.expect("no error"), 0, "an unexpected command");
    }
}

/// Creates a worker in memory and its other side.
pub(super) fn in_memory_worker() -> (Worker, Peer) {
    let (engine_input, input) = duplex(PIPE_BYTES);
    let (output, engine_output) = duplex(PIPE_BYTES);
    let worker = Worker {
        input: Box::new(engine_input),
        output: Box::new(engine_output),
        process: None,
    };
    let peer = Peer {
        input,
        output,
        commands: 0,
    };
    (worker, peer)
}
