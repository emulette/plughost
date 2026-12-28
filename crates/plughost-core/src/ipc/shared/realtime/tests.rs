use super::*;
use crate::{Event, MAX_BLOCK_EVENTS, SampleFormat};

fn descriptor(lanes: usize) -> RingDescriptor {
    RingDescriptor {
        control: 7,
        first_lane: 100,
        lanes,
        config: SlotConfig {
            sample_format: SampleFormat::F32,
            max_frames: 8,
            input_channels: 2,
            output_channels: 2,
            event_slots: 0,
        },
    }
}

/// The application's ring and the worker's view of the same mappings.
fn pair(lanes: usize) -> (Ring, Ring) {
    let owner = Ring::new(descriptor(lanes)).unwrap();
    let control = owner.control_memory().handle().try_clone().unwrap();
    let handles = owner
        .lane_audio()
        .iter()
        .map(|lane| lane.memory.handle().try_clone().unwrap())
        .collect();
    #[cfg(windows)]
    let doorbell = Doorbell {
        event: owner.doorbell().event.try_clone().unwrap(),
    };
    #[cfg(not(windows))]
    let doorbell = Doorbell::new().unwrap();
    // SAFETY: the owner's own mappings, in order.
    let worker = unsafe { Ring::open(owner.descriptor(), control, handles, doorbell) }.unwrap();
    (owner, worker)
}

fn views(output: &mut [Vec<f32>]) -> Vec<&mut [f32]> {
    output.iter_mut().map(Vec::as_mut_slice).collect()
}

fn take(worker: &mut Ring, generation: u64, sequence: u64) -> (Quantum, Vec<Vec<f32>>, Events) {
    let mut input: Vec<Vec<f32>> = (0..2).map(|_| Vec::with_capacity(8)).collect();
    let mut automation = Vec::with_capacity(MAX_BLOCK_EVENTS);
    let mut events = Events::for_block();
    let quantum = worker
        .take::<f32>(
            generation,
            sequence,
            &mut input,
            &mut automation,
            &mut events,
        )
        .unwrap();
    (quantum, input, events)
}

#[test]
fn a_quantum_travels_to_the_worker_and_back_with_its_events() {
    let (mut owner, mut worker) = pair(3);
    owner.start(4, 1000);
    assert_eq!(worker.started(), (4, 1000));
    let mut context = BlockContext::new(8);
    let mut transport = Transport::new(4800, true);
    transport.system_time_ns = Some(i64::MAX);
    transport.chord = Some(crate::Chord::new(9, 0, 0x489));
    context.transport = Some(transport);
    let bell = worker.bell_count();
    let note = Event::note_on(2, 0, 60, 100);
    owner
        .submit::<f32>(
            4,
            1,
            &context,
            &[&[0.5; 8], &[0.25; 8]],
            &[],
            &Events::from_iter([note]),
        )
        .unwrap();
    assert_eq!(owner.submitted(), 1);
    assert_ne!(worker.bell_count(), bell);
    let (quantum, input, events) = take(&mut worker, 4, 1);
    assert_eq!(quantum.context, context);
    assert_eq!(input, [vec![0.5; 8], vec![0.25; 8]]);
    assert_eq!(events, [note]);
    let mut output = vec![vec![0.0; 8]; 2];
    let mut produced = Events::for_block();
    assert_eq!(
        owner
            .read::<f32>(4, 1, &mut views(&mut output), 1, &mut produced)
            .unwrap(),
        None
    );
    let sysex = Event::sysex(3, &[0xF0, 0x7D, 0xF7]);
    worker
        .complete::<f32>(
            &quantum,
            &[&[1.0; 8], &[2.0; 8]],
            &Events::from_iter([note, sysex]),
            &[],
            Finished {
                latency: 32,
                latency_changed: true,
                restart_required: true,
                tail: Tail::Samples(64),
                refused: 3,
            },
        )
        .unwrap();
    assert_eq!(owner.completed(), 1);
    // System exclusive events are copied into the reader's reserved room.
    assert!(matches!(
        owner
            .read::<f32>(4, 1, &mut views(&mut output), 1, &mut produced)
            .unwrap(),
        Some((
            Outcome::Done {
                latency: 32,
                latency_changed: true,
                restart_required: true,
                tail: Tail::Samples(64),
                refused: 3,
                ..
            },
            0
        ))
    ));
    assert_eq!(output, [vec![1.0; 8], vec![2.0; 8]]);
    assert_eq!(produced, [note, sysex]);
    // A callback that missed it reads its events alone, counting those the worker refused.
    let mut late = Events::for_block();
    assert_eq!(owner.read_events(4, 1, 1, &mut late).unwrap(), Some(3));
    assert_eq!(late, [note, sysex]);
    // Another generation's reader does not take it.
    assert_eq!(
        owner
            .read::<f32>(5, 1, &mut views(&mut output), 1, &mut produced)
            .unwrap(),
        None
    );
}

#[test]
fn output_events_beyond_the_readers_room_are_counted_instead() {
    let (mut owner, mut worker) = pair(3);
    owner.start(4, 1000);
    assert_eq!(worker.started(), (4, 1000));
    owner
        .submit::<f32>(
            4,
            1,
            &BlockContext::new(8),
            &[&[0.5; 8], &[0.25; 8]],
            &[],
            &Events::new(),
        )
        .unwrap();
    let (quantum, _, _) = take(&mut worker, 4, 1);
    let sent = Events::from_iter([
        Event::note_on(2, 0, 60, 100),
        Event::sysex(3, &[0xF0, 0x7D, 0xF7]),
    ]);
    worker
        .complete::<f32>(
            &quantum,
            &[&[1.0; 8], &[2.0; 8]],
            &sent,
            &[],
            Finished {
                latency: 32,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(64),
                refused: 0,
            },
        )
        .unwrap();
    // A reader with no room reserved takes the audio and counts both events, the system
    // exclusive one included.
    let mut output = vec![vec![0.0; 8]; 2];
    let mut produced = Events::new();
    assert!(matches!(
        owner
            .read::<f32>(4, 1, &mut views(&mut output), 1, &mut produced)
            .unwrap(),
        Some((Outcome::Done { .. }, 2))
    ));
    assert_eq!(output, [vec![1.0; 8], vec![2.0; 8]]);
    assert!(produced.is_empty());
}

#[test]
fn events_the_worker_refused_past_the_count_stay_at_its_largest() {
    let (mut owner, mut worker) = pair(3);
    owner.start(4, 1000);
    worker.started();
    owner
        .submit::<f32>(
            4,
            1,
            &BlockContext::new(8),
            &[&[0.5; 8], &[0.25; 8]],
            &[],
            &Events::new(),
        )
        .unwrap();
    let (quantum, _, _) = take(&mut worker, 4, 1);
    worker
        .complete::<f32>(
            &quantum,
            &[&[1.0; 8], &[2.0; 8]],
            &Events::from_iter([Event::note_on(2, 0, 60, 100)]),
            &[],
            Finished {
                latency: 32,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(64),
                refused: u64::MAX,
            },
        )
        .unwrap();
    let mut produced = Events::new();
    assert_eq!(
        owner.read_events(4, 1, 1, &mut produced).unwrap(),
        Some(u64::MAX)
    );
}

#[test]
fn a_lane_is_reused_only_after_its_previous_quantum_completed() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, 1000);
    let context = BlockContext::new(8);
    for sequence in 1..=3 {
        assert!(owner.lane_free(sequence));
        owner
            .submit::<f32>(
                1,
                sequence,
                &context,
                &[&[0.0f32; 8][..]; 2],
                &[],
                &Events::new(),
            )
            .unwrap();
    }
    assert!(!owner.lane_free(4));
    let (quantum, _, _) = take(&mut worker, 1, 1);
    worker
        .complete::<f32>(
            &quantum,
            &[&[0.0f32; 8][..]; 2],
            &Events::new(),
            &[],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    assert!(owner.lane_free(4));
    assert!(!owner.lane_free(5));
}

#[test]
fn a_failed_quantum_reports_its_slot_and_kind() {
    let (mut owner, mut worker) = pair(4);
    owner.start(2, 1000);
    owner
        .submit::<f32>(
            2,
            1,
            &BlockContext::new(8),
            &[&[0.0f32; 8][..]; 2],
            &[],
            &Events::new(),
        )
        .unwrap();
    let (quantum, _, _) = take(&mut worker, 2, 1);
    worker
        .fail(2, 1, Some(&quantum), Some(3), FailureKind::Processing)
        .unwrap();
    let mut output = vec![vec![0.0; 8]; 2];
    assert_eq!(
        owner
            .read::<f32>(2, 1, &mut views(&mut output), 1, &mut Events::for_block())
            .unwrap(),
        Some((
            Outcome::Failed {
                slot: Some(3),
                kind: FailureKind::Processing
            },
            0
        ))
    );
}

#[test]
fn completions_after_their_deadline_are_counted_late() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, 0);
    owner
        .submit::<f32>(
            1,
            1,
            &BlockContext::new(8),
            &[&[0.0f32; 8][..]; 2],
            &[],
            &Events::new(),
        )
        .unwrap();
    let (quantum, _, _) = take(&mut worker, 1, 1);
    #[expect(
        clippy::disallowed_methods,
        reason = "the quantum completes after the time it was given; the delay is the case"
    )]
    std::thread::sleep(std::time::Duration::from_millis(1));
    worker
        .complete::<f32>(
            &quantum,
            &[&[0.0f32; 8][..]; 2],
            &Events::new(),
            &[],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    let completions = owner.completions();
    assert_eq!(completions.late, 1);
    assert_eq!(completions.count, 1);
    assert!(completions.ticks >= clock::ticks(std::time::Duration::from_millis(1)));
    assert_eq!(completions.longest, completions.ticks);
}

#[test]
fn completions_sum_their_times_and_keep_the_longest() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, u64::MAX);
    let ms = |ms| clock::ticks(std::time::Duration::from_millis(ms));
    // Milliseconds before the worker takes each quantum, and while it processes it: each stamp is
    // moved back by them instead of waiting.
    let times = [(2, 3), (1, 4)];
    for (sequence, (waiting, processing)) in (1..).zip(times) {
        let before = clock::now();
        owner
            .submit::<f32>(
                1,
                sequence,
                &BlockContext::new(8),
                &[&[0.0f32; 8][..]; 2],
                &[],
                &Events::new(),
            )
            .unwrap();
        let submitted = clock::now();
        let header = owner.control.header(owner.lane(sequence), false);
        let stamp = owner.control.word(header + STAMP);
        assert!((before..=submitted).contains(&stamp.load(Ordering::Relaxed)));
        stamp.fetch_sub(ms(waiting) + ms(processing), Ordering::Relaxed);
        let (mut quantum, _, _) = take(&mut worker, 1, sequence);
        assert!((submitted..=clock::now()).contains(&quantum.taken_at));
        quantum.taken_at -= ms(processing);
        worker
            .complete::<f32>(
                &quantum,
                &[&[0.0f32; 8][..]; 2],
                &Events::new(),
                &[],
                Finished {
                    latency: 0,
                    latency_changed: false,
                    restart_required: false,
                    tail: Tail::Samples(0),
                    refused: 0,
                },
            )
            .unwrap();
    }
    let measured = (1..).zip(times).map(|(sequence, (waiting, least))| {
        let mut output = vec![vec![0.0; 8]; 2];
        let read = owner
            .read::<f32>(
                1,
                sequence,
                &mut views(&mut output),
                1,
                &mut Events::for_block(),
            )
            .unwrap();
        let Some((
            Outcome::Done {
                processing,
                elapsed,
                ..
            },
            0,
        )) = read
        else {
            panic!("{read:?}");
        };
        // The processing leaves out the wait before the worker took the quantum.
        assert!(processing >= ms(least));
        assert!(elapsed - processing >= ms(waiting));
        (elapsed, processing)
    });
    let [first, second]: [(u64, u64); 2] = measured.collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(
        owner.completions(),
        Completions {
            count: 2,
            late: 0,
            ticks: first.0 + second.0,
            longest: first.0.max(second.0),
            processing: first.1 + second.1,
            longest_processing: first.1.max(second.1),
        }
    );
}

#[test]
fn completions_of_a_later_ring_add_to_an_earlier_one() {
    let earlier = Completions {
        count: 2,
        late: 1,
        ticks: 30,
        longest: 20,
        processing: 12,
        longest_processing: 8,
    };
    let later = Completions {
        count: 3,
        late: 0,
        ticks: 15,
        longest: 9,
        processing: 6,
        longest_processing: 3,
    };
    assert_eq!(
        earlier.and(later),
        Completions {
            count: 5,
            late: 1,
            ticks: 45,
            longest: 20,
            processing: 18,
            longest_processing: 8,
        }
    );
}

#[test]
fn a_quantum_the_worker_could_not_take_is_not_counted_late() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, 0);
    owner
        .submit::<f32>(
            1,
            1,
            &BlockContext::new(8),
            &[&[0.0f32; 8][..]; 2],
            &[],
            &Events::new(),
        )
        .unwrap();
    #[expect(
        clippy::disallowed_methods,
        reason = "the quantum completes after the time it was given; the delay is the case"
    )]
    std::thread::sleep(std::time::Duration::from_millis(1));
    worker
        .fail(1, 1, None, None, FailureKind::Protocol)
        .unwrap();
    assert_eq!(owner.completions(), Completions::default());
}

#[test]
fn a_worker_cannot_take_a_quantum_of_another_generation() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, 1000);
    owner
        .submit::<f32>(
            1,
            1,
            &BlockContext::new(8),
            &[&[0.0f32; 8][..]; 2],
            &[],
            &Events::new(),
        )
        .unwrap();
    let mut input: Vec<Vec<f32>> = (0..2).map(|_| Vec::with_capacity(8)).collect();
    assert!(
        worker
            .take::<f32>(2, 1, &mut input, &mut Vec::new(), &mut Events::for_block())
            .is_err()
    );
    assert!(
        worker
            .take::<f32>(1, 2, &mut input, &mut Vec::new(), &mut Events::for_block())
            .is_err()
    );
}

#[test]
fn a_new_generation_reads_and_frees_only_its_own_quanta() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, 1000);
    let context = BlockContext::new(8);
    for sequence in 1..=3 {
        owner
            .submit::<f32>(
                1,
                sequence,
                &context,
                &[&[0.5f32; 8][..]; 2],
                &[],
                &Events::new(),
            )
            .unwrap();
        let (quantum, _, _) = take(&mut worker, 1, sequence);
        worker
            .complete::<f32>(
                &quantum,
                &[&[0.5f32; 8][..]; 2],
                &Events::new(),
                &[],
                Finished {
                    latency: 0,
                    latency_changed: false,
                    restart_required: false,
                    tail: Tail::Samples(0),
                    refused: 0,
                },
            )
            .unwrap();
    }
    owner.start(2, 1000);
    owner
        .submit::<f32>(2, 1, &context, &[&[0.0f32; 8][..]; 2], &[], &Events::new())
        .unwrap();
    let mut output = vec![vec![0.0; 8]; 2];
    // The lanes still hold the earlier generation's outputs, which are not this one's.
    assert_eq!(
        owner
            .read::<f32>(2, 1, &mut views(&mut output), 1, &mut Events::for_block())
            .unwrap(),
        None
    );
    assert!(!owner.lane_free(4));
}

#[test]
fn a_resync_numbers_the_adopted_generation_from_one() {
    let (mut owner, mut worker) = pair(3);
    owner.start(1, 1000);
    let context = BlockContext::new(8);
    for sequence in 1..=3 {
        owner
            .submit::<f32>(
                1,
                sequence,
                &context,
                &[&[0.5f32; 8][..]; 2],
                &[],
                &Events::new(),
            )
            .unwrap();
    }
    let (quantum, _, _) = take(&mut worker, 1, 1);
    worker
        .complete::<f32>(
            &quantum,
            &[&[0.5f32; 8][..]; 2],
            &Events::new(),
            &[],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    // The worker goes on; the quanta it has not taken yet are not taken any more.
    owner.control().resync(2);
    assert_eq!(worker.submitted(), 0);
    assert_eq!(worker.adopt(), 2);
    assert_eq!(owner.completed(), 0);
    for sequence in 1..=3 {
        assert!(owner.lane_free(sequence));
        owner
            .submit::<f32>(
                2,
                sequence,
                &context,
                &[&[0.0f32; 8][..]; 2],
                &[],
                &Events::new(),
            )
            .unwrap();
    }
    // Lanes free up as the new generation's quanta complete, whatever the old one completed.
    assert!(!owner.lane_free(4));
    let mut output = vec![vec![0.0; 8]; 2];
    assert_eq!(
        owner
            .read::<f32>(2, 1, &mut views(&mut output), 1, &mut Events::for_block())
            .unwrap(),
        None
    );
    let (quantum, input, _) = take(&mut worker, 2, 1);
    assert_eq!(input, [vec![0.0; 8], vec![0.0; 8]]);
    worker
        .complete::<f32>(
            &quantum,
            &[&[1.0f32; 8][..]; 2],
            &Events::new(),
            &[],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    assert!(owner.lane_free(4));
    assert!(matches!(
        owner
            .read::<f32>(2, 1, &mut views(&mut output), 1, &mut Events::for_block())
            .unwrap(),
        Some((Outcome::Done { .. }, 0))
    ));
    assert_eq!(output, [vec![1.0; 8], vec![1.0; 8]]);
}

#[test]
fn rings_outside_the_supported_lane_counts_are_refused() {
    for lanes in [0, 2, MAX_LANES + 1] {
        assert!(Ring::new(descriptor(lanes)).is_err(), "{lanes}");
    }
}

#[test]
fn a_ring_whose_lanes_number_past_the_generations_is_refused() {
    let mut overflowing = descriptor(3);
    overflowing.first_lane = u64::MAX - 1;
    assert_eq!(
        Ring::new(overflowing).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn completions_that_add_past_the_counts_stay_at_their_largest() {
    let full = Completions {
        count: u64::MAX,
        late: u64::MAX,
        ticks: u64::MAX,
        longest: u64::MAX,
        processing: u64::MAX,
        longest_processing: u64::MAX,
    };
    let later = Completions {
        count: 1,
        late: 1,
        ticks: 1,
        longest: 1,
        processing: 1,
        longest_processing: 1,
    };
    assert_eq!(full.and(later), full);
}

/// How long a wait that must end may take before it counts as a hang.
const HANG: std::time::Duration = std::time::Duration::from_secs(60);

/// The calling thread's Mach port, for [`asleep`].
#[cfg(target_os = "macos")]
fn this_thread() -> u32 {
    unsafe extern "C" {
        fn pthread_self() -> *mut std::ffi::c_void;
        fn pthread_mach_thread_np(thread: *mut std::ffi::c_void) -> u32;
    }
    // SAFETY: the calling thread's own handle is valid.
    unsafe { pthread_mach_thread_np(pthread_self()) }
}

/// Whether the live thread `thread` of this process is blocked in the kernel.
#[cfg(target_os = "macos")]
fn asleep(thread: u32) -> bool {
    const THREAD_BASIC_INFO: u32 = 3;
    const TH_STATE_WAITING: i32 = 3;
    /// The words of a `thread_basic_info`, and the one that holds the run state.
    const WORDS: usize = 10;
    const RUN_STATE: usize = 6;

    unsafe extern "C" {
        fn thread_info(thread: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
    }

    let mut info = [0i32; WORDS];
    let mut count = WORDS as u32;
    // SAFETY: `info` has room for the count passed; a port of no thread fails.
    let result = unsafe { thread_info(thread, THREAD_BASIC_INFO, info.as_mut_ptr(), &mut count) };
    assert_eq!(result, 0);
    info[RUN_STATE] == TH_STATE_WAITING
}

/// The calling thread's ID, for [`asleep`].
#[cfg(target_os = "linux")]
fn this_thread() -> u32 {
    rustix::thread::gettid().as_raw_nonzero().get() as u32
}

/// Whether the live thread `thread` of this process is blocked in the kernel.
#[cfg(target_os = "linux")]
fn asleep(thread: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/self/task/{thread}/stat")).unwrap();
    // The state follows the name, which is in parentheses and may hold any character.
    let (_, state) = stat.rsplit_once(") ").unwrap();
    state.starts_with('S')
}

/// A ring has a sleeping worker to wake only once it sleeps, which the system tells.
#[test]
#[cfg(unix)]
fn the_doorbell_wakes_a_waiting_worker() {
    let (owner, worker) = pair(3);
    let control = worker.control();
    let last = control.bell_count();
    let (waiting, waits) = std::sync::mpsc::channel();
    let (woken, wakes) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        waiting.send(this_thread()).unwrap();
        // From here on the thread blocks nowhere but in its wait.
        while control.bell_count() == last {
            control.wait(last);
        }
        let _ = woken.send(());
    });
    let waiter = waits.recv().unwrap();
    let started = std::time::Instant::now();
    while !asleep(waiter) {
        assert!(started.elapsed() < HANG, "the worker did not wait");
        std::thread::yield_now();
    }
    owner.control().ring();
    wakes
        .recv_timeout(HANG)
        .expect("the ring did not wake the worker");
}

/// The event a ring sets stays set until a wait takes it, so the worker's wait ends whether it
/// began before the ring or after it. A wait for the count the ring left ends by the event alone.
#[test]
#[cfg(windows)]
fn the_doorbell_wakes_a_waiting_worker() {
    let (owner, worker) = pair(3);
    let control = worker.control();
    owner.control().ring();
    let (woken, wakes) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        control.wait(control.bell_count());
        let _ = woken.send(());
    });
    wakes
        .recv_timeout(HANG)
        .expect("the ring did not wake the worker");
}
