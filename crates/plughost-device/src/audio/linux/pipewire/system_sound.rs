//! What the system's other programs play, as an input: whose streams they are, and how the input
//! gets them. Unmuted, their ports are linked to a stream that records, beside the device they
//! play on. Muted, the input is a sink that the session manager moves them to.

use std::collections::{BTreeMap, BTreeSet};

use super::pod;
use super::server::{Graph, PlaybackInfo, Setting};
use crate::audio::Direction;

/// What the names of the sinks that programs are moved to begin with, by which every process that
/// has this crate leaves them out of its devices. The rest is a part that no other run has: the
/// session manager remembers the name of the sink a program was moved to, and moves it there again
/// as it plays anew.
pub(super) const SINK: &str = "plughost-system-sound-";

/// The channels of the input, by the names of their positions.
pub(super) const CHANNELS: [&str; 2] = ["FL", "FR"];
/// The positions that are heard on one side. All others are heard on both.
const LEFT: [&str; 3] = ["FL", "SL", "RL"];
const RIGHT: [&str; 3] = ["FR", "SR", "RR"];

/// What is to be done for the programs. Links are between ports, by their global IDs.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Act {
    Link {
        output: u32,
        input: u32,
    },
    Unlink {
        output: u32,
        input: u32,
    },
    /// Sets the target of the stream `node`, or deletes it.
    ///
    /// The session manager stores the targets of programs by their names. When this process dies
    /// it has the name of a sink that is gone, and plays the program on the default device from
    /// then on, also where a person had put it on another by hand.
    Move {
        node: u32,
        target: Option<Setting>,
    },
}

/// The stream that takes the sound of the programs, by the global IDs of its objects.
#[derive(Clone, Copy, Debug)]
pub(super) struct Taker {
    pub client: u32,
    /// The node of its input, a sink if it is `muted`.
    pub input: u32,
    pub output: Option<u32>,
    pub muted: bool,
}

/// How the sound of a program's stream comes to the input.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Taken {
    /// By links, for as long as it plays.
    Linked,
    /// By links, while another stream of this kind has it muted.
    Shared,
    /// By the session manager, which was told to move it. `before` is the target it had, and
    /// `told` whether the metadata has the new one by now.
    Moved { before: Option<Setting>, told: bool },
    /// Not at all, for as long as it is there. It played on what the output plays: taken again when
    /// it does no more, it might do so again at once, as when two streams of this kind take each
    /// other's sound. Or a person moved it away from the sink.
    Left,
}

/// The programs whose sound a stream takes, from its start to its stop.
pub(super) struct Programs {
    taker: Taker,
    taken: BTreeMap<u32, Taken>,
    links: BTreeSet<(u32, u32)>,
}

impl Programs {
    pub(super) fn new(taker: Taker) -> Programs {
        Programs {
            taker,
            taken: BTreeMap::new(),
            links: BTreeSet::new(),
        }
    }

    /// What is to be done now that the graph is as it is.
    pub(super) fn look(&mut self, graph: &Graph) -> Vec<Act> {
        let mut moves = Vec::new();
        let mut before = std::mem::take(&mut self.taken);
        for node in graph.playbacks.keys().copied() {
            if let Some(taken) = self.next(graph, node, before.remove(&node), &mut moves) {
                self.taken.insert(node, taken);
            }
        }
        let links = self.wanted_links(graph);
        let ports = |(output, input): &(u32, u32)| (*output, *input);
        let gone = self.links.difference(&links).map(ports);
        let new = links.difference(&self.links).map(ports);
        let acts = gone
            .map(|(output, input)| Act::Unlink { output, input })
            .chain(moves)
            .chain(new.map(|(output, input)| Act::Link { output, input }))
            .collect();
        self.links = links;
        acts
    }

    /// Puts back the programs that were moved. The links go with the ports of the input.
    pub(super) fn end(self, graph: &Graph) -> Vec<Act> {
        let taken = self.taken.into_iter();
        taken
            .filter(|_| !graph.lost)
            .filter_map(|(node, taken)| put_back(node, taken))
            .collect()
    }

    /// How the stream `node` is taken from now on, which was `taken` before.
    fn next(
        &self,
        graph: &Graph,
        node: u32,
        taken: Option<Taken>,
        moves: &mut Vec<Act>,
    ) -> Option<Taken> {
        let feeds = |output| graph.feeds(output, node);
        let left = if taken == Some(Taken::Left) {
            return taken;
        } else if !is_program(graph, node, self.taker.client) {
            None
        } else if self.taker.output.is_some_and(feeds) {
            Some(Taken::Left)
        } else {
            return self.take(graph, node, taken, moves);
        };
        let target = graph.targets.get(&node);
        // Not where a person moved it meanwhile.
        let ours = taken.filter(|taken| match taken {
            Taken::Moved { told: true, .. } => self.is_ours(graph, target),
            _ => true,
        });
        moves.extend(ours.and_then(|taken| put_back(node, taken)));
        left
    }

    /// How the stream `node`, which is a program's, is taken from now on.
    fn take(
        &self,
        graph: &Graph,
        node: u32,
        taken: Option<Taken>,
        moves: &mut Vec<Act>,
    ) -> Option<Taken> {
        // With its ports, the session manager is done with what it does for a new stream, such as
        // telling it the target that it stored, which would come after the one told here.
        if taken.is_none() && ports(graph, node, Direction::Input).next().is_none() {
            return None;
        }
        let stays = |info: PlaybackInfo| info.stays;
        let info = graph.playbacks.get(&node).and_then(|found| found.info);
        if !self.taker.muted || info.is_some_and(stays) {
            return Some(Taken::Linked);
        }
        let target = graph.targets.get(&node);
        if self.is_ours(graph, target) {
            let before = match taken {
                Some(Taken::Moved { before, .. }) => before,
                _ => None,
            };
            return Some(Taken::Moved { before, told: true });
        }
        let others = target.is_some_and(|target| {
            let mut sinks = graph.nodes.values().filter(|sink| sink.mutes());
            sinks.any(|sink| sink.serial.to_string() == target.value)
        });
        Some(match taken {
            Some(Taken::Moved { told: false, .. }) if others => return taken,
            Some(Taken::Moved { told: false, .. }) => Taken::Moved {
                before: target.cloned(),
                told: false,
            },
            _ if others => Taken::Shared,
            Some(Taken::Moved { .. }) => Taken::Left,
            _ => {
                let Some(sink) = graph.node(self.taker.input) else {
                    return taken;
                };
                moves.push(Act::Move {
                    node,
                    target: Some(Setting {
                        kind: Some("Spa:Id".to_owned()),
                        value: sink.serial.to_string(),
                    }),
                });
                Taken::Moved {
                    before: target.cloned(),
                    told: false,
                }
            }
        })
    }

    /// Whether `target` is the sink of this stream.
    fn is_ours(&self, graph: &Graph, target: Option<&Setting>) -> bool {
        let sink = graph.node(self.taker.input);
        let is =
            |target: &Setting| sink.is_some_and(|sink| sink.serial.to_string() == target.value);
        target.is_some_and(is)
    }

    /// The links that bring what is taken by links to the input.
    fn wanted_links(&self, graph: &Graph) -> BTreeSet<(u32, u32)> {
        let inputs = CHANNELS.map(|name| {
            let mut ports = ports(graph, self.taker.input, Direction::Output);
            let port = ports.find(|(_, position)| *position == pod::position(name));
            port.map(|(id, _)| id)
        });
        let linked = |node: u32| {
            let ours = |(port, _): (u32, u32)| self.links.iter().any(|(output, _)| *output == port);
            ports(graph, node, Direction::Input).any(ours)
        };
        let programs = (self.taken.iter())
            .filter(|(_, taken)| matches!(taken, Taken::Linked | Taken::Shared))
            .filter(|(node, _)| linked(**node) || self.plays_elsewhere(graph, **node))
            .flat_map(|(node, _)| ports(graph, *node, Direction::Input));
        let sides = programs.flat_map(|(output, position)| {
            let is = |names: &[&str]| names.iter().any(|name| pod::position(name) == position);
            let [left, right] = inputs;
            [left.filter(|_| !is(&RIGHT)), right.filter(|_| !is(&LEFT))]
                .into_iter()
                .flatten()
                .map(move |input| (output, input))
        });
        sides.collect()
    }

    /// Whether the stream `node` is linked to where it plays, and no more to here if it was moved
    /// away: the server refuses a second link between two ports.
    fn plays_elsewhere(&self, graph: &Graph, node: u32) -> bool {
        let mut played_on = (graph.links.values())
            .filter(|(output, _)| *output == node)
            .map(|(_, input)| *input)
            .peekable();
        played_on.peek().is_some() && played_on.all(|input| input != self.taker.input)
    }
}

/// What puts the stream `node` back to where it played, if it was moved.
fn put_back(node: u32, taken: Taken) -> Option<Act> {
    match taken {
        Taken::Moved { before, .. } => Some(Act::Move {
            node,
            target: before,
        }),
        _ => None,
    }
}

/// The ports that the node `id` has in `direction` and their positions, without monitors.
fn ports(graph: &Graph, id: u32, direction: Direction) -> impl Iterator<Item = (u32, u32)> {
    (graph.ports.iter())
        .filter(move |(_, port)| port.node == id && port.direction == direction && !port.monitor)
        .map(|(port_id, port)| (*port_id, port.position))
}

/// Whether the stream `node` is one of another program than that of `client`, which is of this
/// process, as far as is known by now. One that carries on what goes into a device, as the second
/// half of a loopback, an effect chain or an echo canceller does, is none: that is heard where it
/// goes in.
fn is_program(graph: &Graph, node: u32, client: u32) -> bool {
    let Some(playback) = graph.playbacks.get(&node) else {
        return false;
    };
    let (Some(info), Some(ours)) = (playback.info, graph.clients.get(&client)) else {
        return false;
    };
    // As the server has them: the number a process sees of itself is another in a container.
    let of_this_process = match playback
        .client
        .map(|theirs| (theirs, graph.clients.get(&theirs)))
    {
        // Told soon.
        Some((_, None)) => return false,
        Some((theirs, Some(process))) => theirs == client || (process.is_some() && process == ours),
        None => false,
    };
    let group = graph.link_groups.get(&node);
    let carries = group.is_some()
        && (graph.nodes.iter()).any(|(device, found)| {
            found.has(Direction::Output) && graph.link_groups.get(device) == group
        });
    !of_this_process && info.pulse_process != Some(std::process::id()) && !carries
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: u32 = 1;
    const INPUT: u32 = 2;
    const OUTPUT: u32 = 3;
    const PROGRAM: u32 = 4;
    const OTHER: u32 = 5;
    const PORT: u32 = 40;
    const OUR_CLIENT: u32 = 60;
    const THEIR_CLIENT: u32 = 61;
    /// The process of our client as the server has it, which is not the number this one sees.
    const OUR_PROCESS: &str = "7000001";

    fn add_node(graph: &mut Graph, id: u32, class: &str, name: &str) {
        graph.add_node(id, |key| match key.to_str().ok()? {
            "media.class" => Some(class.to_owned()),
            "node.name" => Some(name.to_owned()),
            "object.serial" => Some((100 + id).to_string()),
            "client.id" => Some(THEIR_CLIENT.to_string()),
            _ => None,
        });
    }

    fn add_port(graph: &mut Graph, id: u32, node: u32, direction: &str, channel: &str) {
        graph.add_port(id, |key| match key.to_str().ok()? {
            "node.id" => Some(node.to_string()),
            "port.id" => Some("0".to_owned()),
            "port.direction" => Some(direction.to_owned()),
            "audio.channel" => Some(channel.to_owned()),
            _ => None,
        });
    }

    /// A program that plays on a device, as does the output of a stream with the system's sound.
    fn playing() -> Graph {
        let mut graph: Graph = Default::default();
        add_node(&mut graph, DEVICE, "Audio/Sink", "speakers");
        add_node(&mut graph, INPUT, "Audio/Sink", &format!("{SINK}ours"));
        add_node(&mut graph, PROGRAM, "Stream/Output/Audio", "player");
        add_port(&mut graph, 20, INPUT, "in", "FL");
        add_port(&mut graph, 21, INPUT, "in", "FR");
        add_port(&mut graph, PORT, PROGRAM, "out", "FL");
        graph.clients = BTreeMap::from([
            (OUR_CLIENT, Some(OUR_PROCESS.to_owned())),
            (THEIR_CLIENT, Some("7000002".to_owned())),
        ]);
        graph.links = BTreeMap::from([(50, (OUTPUT, DEVICE)), (51, (PROGRAM, DEVICE))]);
        for node in [INPUT, OUTPUT] {
            graph.link_groups.insert(node, "ours".to_owned());
        }
        info(&mut graph).pulse_process = None;
        graph
    }

    fn info(graph: &mut Graph) -> &mut PlaybackInfo {
        let playback = graph.playbacks.get_mut(&PROGRAM).unwrap();
        playback.info.get_or_insert_default()
    }

    fn programs(muted: bool) -> Programs {
        Programs::new(Taker {
            client: OUR_CLIENT,
            input: INPUT,
            output: Some(OUTPUT),
            muted,
        })
    }

    fn setting(value: u32) -> Setting {
        Setting {
            kind: Some("Spa:Id".to_owned()),
            value: value.to_string(),
        }
    }

    #[test]
    fn only_other_programs_that_our_output_does_not_feed_are_taken() {
        type Change = fn(&mut Graph);
        let cases: [(&str, Change, bool); 8] = [
            ("a program", |_| (), true),
            (
                "ours, by the socket's process",
                |graph| {
                    let process = Some(OUR_PROCESS.to_owned());
                    graph.clients.insert(THEIR_CLIENT, process);
                },
                false,
            ),
            (
                "ours, through PulseAudio's protocol",
                |graph| info(graph).pulse_process = Some(std::process::id()),
                false,
            ),
            (
                "a client that is not told yet",
                |graph| {
                    graph.clients.remove(&THEIR_CLIENT);
                },
                false,
            ),
            (
                "the far end of a loopback with a sink",
                |graph| {
                    add_node(graph, OTHER, "Audio/Sink", "cable");
                    for node in [OTHER, PROGRAM] {
                        graph.link_groups.insert(node, "cable".to_owned());
                    }
                },
                false,
            ),
            (
                "an effect between two streams",
                |graph| {
                    for node in [OTHER, PROGRAM] {
                        graph.link_groups.insert(node, "effect".to_owned());
                    }
                },
                true,
            ),
            (
                "one that records what we play and plays it on",
                |graph| {
                    for node in [OTHER, PROGRAM] {
                        graph.link_groups.insert(node, "effect".to_owned());
                    }
                    graph.links.insert(52, (OUTPUT, OTHER));
                },
                false,
            ),
            (
                "one whose info has not come",
                |graph| graph.playbacks.get_mut(&PROGRAM).unwrap().info = None,
                false,
            ),
        ];
        for (what, change, taken) in cases {
            let mut graph = playing();
            change(&mut graph);
            let link = Act::Link {
                output: PORT,
                input: 20,
            };
            let expected = if taken { vec![link] } else { vec![] };
            assert_eq!(programs(false).look(&graph), expected, "{what}");
        }
    }

    #[test]
    fn a_program_that_begins_to_play_what_we_play_is_let_go_for_good() {
        let mut graph = playing();
        let mut programs = programs(true);
        graph.targets.insert(PROGRAM, setting(7));
        assert_eq!(programs.look(&graph).len(), 1);
        graph.targets.insert(PROGRAM, setting(100 + INPUT));
        graph.links.insert(52, (OUTPUT, PROGRAM));
        let back = Act::Move {
            node: PROGRAM,
            target: Some(setting(7)),
        };
        assert_eq!(programs.look(&graph), [back]);
        graph.targets.insert(PROGRAM, setting(7));
        graph.links.remove(&52);
        assert_eq!(programs.look(&graph), []);
    }

    #[test]
    fn a_muted_program_is_put_back_unless_it_was_moved_from_here() {
        let moved_to = |target| Act::Move {
            node: PROGRAM,
            target,
        };
        for before in [None, Some(setting(7))] {
            for (what, now, acts, back) in [
                ("on ours", 100 + INPUT, vec![], true),
                ("on a person's", 100 + DEVICE, vec![], false),
                (
                    "on that of another stream like this one",
                    100 + OTHER,
                    vec![Act::Link {
                        output: PORT,
                        input: 20,
                    }],
                    false,
                ),
            ] {
                let mut graph = playing();
                add_node(&mut graph, OTHER, "Audio/Sink", &format!("{SINK}theirs"));
                graph
                    .targets
                    .extend(before.clone().map(|target| (PROGRAM, target)));
                let mut programs = programs(true);
                let ours = Some(setting(100 + INPUT));
                assert_eq!(programs.look(&graph), [moved_to(ours.clone())]);
                graph.targets.extend(ours.map(|target| (PROGRAM, target)));
                assert_eq!(programs.look(&graph), []);
                graph.targets.insert(PROGRAM, setting(now));
                assert_eq!(programs.look(&graph), acts, "{what}");
                let expected = back.then(|| moved_to(before.clone()));
                assert_eq!(programs.end(&graph), Vec::from_iter(expected), "{what}");
            }
        }
    }
}
