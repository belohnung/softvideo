//! Record handles and values only; client pNext chains expire on return

use crate::{
    abi::find,
    query::{CopyResults, Query},
    session::{Operation, Scope},
};
use lye::{VkResult, vk};

const INVALID: vk::Result = vk::Result::ERROR_VALIDATION_FAILED_EXT;

pub(crate) enum Command {
    CopyQueries(CopyResults),
    ResetQueries(Query, u32),
    Video(Scope, Operation, Option<Query>),
}

#[derive(Default)]
pub struct Recorder {
    state: RecordingState,
    pub(crate) commands: Vec<Command>,
}

#[derive(Default)]
enum RecordingState {
    #[default]
    Initial,
    Recording,
    Coding(Scope),
    Querying(Scope, Query),
    Executable,
    Invalid(vk::Result),
}

pub(crate) enum Event {
    Begin,
    End,
    ResetQueries(Query, u32),
    CopyQueries(CopyResults),
    BeginCoding(Scope),
    EndCoding,
    BeginQuery(Query),
    EndQuery(Query),
    Video(VkResult<Operation>, Option<Query>),
}

impl Recorder {
    pub(crate) fn step(&mut self, event: Event) -> vk::Result {
        use RecordingState as S;
        match (&self.state, event) {
            (_, Event::Begin) => {
                self.commands.clear();
                self.state = S::Recording;
            }
            (S::Invalid(e), _) => return *e,
            (S::Recording, Event::End) => self.state = S::Executable,
            (S::Recording, Event::ResetQueries(first, count)) => {
                self.commands.push(Command::ResetQueries(first, count))
            }
            (S::Recording, Event::CopyQueries(copy)) => {
                self.commands.push(Command::CopyQueries(copy))
            }
            (S::Recording, Event::BeginCoding(scope)) => self.state = S::Coding(scope),
            (S::Coding(_), Event::EndCoding) => self.state = S::Recording,
            (S::Coding(scope), Event::BeginQuery(q)) => self.state = S::Querying(*scope, q),
            (S::Querying(scope, current), Event::EndQuery(q)) if *current == q => {
                self.state = S::Coding(*scope)
            }
            (S::Querying(scope, q), Event::Video(Ok(op), None)) => {
                self.commands.push(Command::Video(*scope, op, Some(*q)))
            }
            (S::Coding(scope), Event::Video(Ok(op), inline)) => {
                self.commands.push(Command::Video(*scope, op, inline))
            }
            (_, Event::Video(Err(e), _)) => self.state = S::Invalid(e),
            _ => self.state = S::Invalid(INVALID),
        }
        if let S::Invalid(e) = self.state {
            e
        } else {
            vk::Result::SUCCESS
        }
    }
}

pub(crate) unsafe fn read_control(i: &vk::VideoCodingControlInfoKHR, mut push: impl FnMut(Event)) {
    if i.flags.contains(vk::VideoCodingControlFlagsKHR::RESET) {
        push(Event::Video(Ok(Operation::Reset), None));
    }
    if i.flags
        .contains(vk::VideoCodingControlFlagsKHR::ENCODE_RATE_CONTROL)
    {
        let rate = unsafe { find::<vk::VideoEncodeRateControlInfoKHR>(i.p_next) }
            .ok_or(INVALID)
            .and_then(|control| unsafe { crate::encode::Rate::read(control) });
        push(Event::Video(rate.map(Operation::RateControl), None));
    }
}

pub(crate) unsafe fn inline(next: *const std::ffi::c_void) -> Option<Query> {
    unsafe { find::<vk::VideoInlineQueryInfoKHR>(next) }.map(|i| Query {
        pool: i.query_pool,
        index: i.first_query,
    })
}
