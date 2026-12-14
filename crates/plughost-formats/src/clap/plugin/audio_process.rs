use super::*;
impl Processor {
    pub(super) fn process_audio_impl<S: plughost_core::Sample>(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), ClapError> {
        produced.clear();
        // The plugin's events are admitted straight into `produced`, within its reserved room.
        produced.reserve_block();
        let mut engine = lock(&self.engine);
        if engine.processor.is_none() && engine.reactivating.is_some() {
            for channel in output.iter_mut() {
                channel.fill(S::default());
            }
            return Ok(());
        }
        let Engine {
            processor: Some(processor),
            prepared: Some(prepared),
            restart_deferred,
            mpe,
            ..
        } = &mut *engine
        else {
            return Err(ClapError::NotPrepared);
        };
        // A restart requested during an earlier block is reported from the next one, unless it
        // is deferred; the owning thread prepares the plugin again.
        if !*restart_deferred
            && processor.access_shared_handler(|shared| {
                shared.restart_requested.load(Ordering::Relaxed)
                    || shared.latency_changed.load(Ordering::Relaxed)
            })
        {
            return Err(ClapError::RestartRequired);
        }
        if S::FORMAT != prepared.config.sample_format {
            return Err(ClapError::Input(
                plughost_core::InputError::AudioSampleFormat,
            ));
        }
        plughost_core::internal::validate_block(
            context,
            prepared.config.sample_rate,
            automation.len(),
            events,
            |port| prepared.event_inputs.get(port).copied().flatten().is_some(),
        )
        .map_err(ClapError::Input)?;
        let frames = context.frames;
        // Explicit bus preparation flattens every active port; main-bus preparation uses main ports.
        let all_buses = prepared.audio_config.is_some();
        let (main_inputs, main_outputs) = if all_buses {
            prepared.buffers.active_channels()
        } else {
            (
                prepared.main_input.map_or(0, |i| prepared.inputs[i]),
                prepared.main_output.map_or(0, |i| prepared.outputs[i]),
            )
        };
        if !plughost_core::internal::buffers_fit(
            input,
            output,
            (main_inputs, main_outputs),
            frames,
            prepared.config.max_block_size,
        ) {
            return Err(ClapError::Input(plughost_core::InputError::AudioBuffers));
        }
        if !plughost_core::internal::changes_fit(automation, frames) {
            return Err(ClapError::Input(plughost_core::InputError::Automation));
        }
        if frames == 0 {
            return Ok(());
        }

        prepared.automation.clear();
        for change in automation {
            let parameter = prepared.parameters.get(change.id).ok_or(ClapError::Input(
                plughost_core::InputError::UnknownParameter { id: change.id },
            ))?;
            parameter
                .info
                .automation_value(change.value)
                .map_err(ClapError::Input)?;
            let plain = parameter
                .plain(change.value)
                .ok_or(ClapError::ParameterResult)?;
            prepared
                .automation
                .push((change.offset as u32, parameter.native, plain));
        }
        let transport = context
            .transport
            .map(|value| super::super::transport::event(value, prepared.config.sample_rate))
            .transpose()?;
        let next_time = prepared
            .steady_time
            .checked_add(frames as u64)
            .filter(|time| *time <= i64::MAX as u64)
            .ok_or(ClapError::Input(plughost_core::InputError::Transport))?;
        // Starting can fail without processing anything. Keep host edits queued until it
        // succeeds so the next block can retry them.
        let started = in_audio_context(|| {
            let _audit = plughost_core::audit::plugin();
            let _floats = crate::float_mode::FlushToZero::enter();
            processor.ensure_processing_started()
        })
        .map_err(ClapError::Process)?;
        // Host edits apply from the start of the block, so they come before the notes. They stay
        // queued until the plugin has processed the block.
        let input_events_buffer = &mut prepared.input_events;
        input_events_buffer.clear();
        let edits = started.access_shared_handler(|shared| {
            shared.flush_requested.store(false, Ordering::Relaxed);
            shared.copy_pending(|id, value| {
                if let Some(id) = ClapId::from_raw(id) {
                    input_events_buffer.parameter(0, id, value);
                }
            })
        });
        for &(offset, id, value) in &prepared.automation {
            input_events_buffer.parameter(offset, id, value);
        }
        let mut undelivered_system = 0;
        for event in events {
            if let Some(&Some(dialects)) = prepared.event_inputs.get(event.port) {
                // With MPE on, a port that takes MIDI with MPE gets the notes that came as MIDI as
                // MIDI too, in one stream with the expressions; notes that came as note events,
                // with their IDs and expressions, stay CLAP notes.
                let midi = matches!(event.data, plughost_core::EventData::Midi(_));
                let dialects = if *mpe && midi && dialects.supports(NoteDialect::MidiMpe) {
                    dialects.difference(NoteDialects::CLAP)
                } else {
                    dialects
                };
                if input_events::InputBuffer::drops_system_message(&event, dialects) {
                    undelivered_system += 1;
                }
                input_events_buffer.note(&event, dialects);
            }
        }
        input_events_buffer.sort();
        let parameter_events =
            started.access_shared_handler(|shared| shared.parameter_events.clone());
        let mut output_events_buffer = output_events::ProcessOutput {
            parameters: events::ParameterOutput {
                parameters: &prepared.parameters,
                queue: &parameter_events,
            },
            events: produced,
            sounding: &mut prepared.sounding,
            ledger: &mut prepared.ledger,
            frames,
            refused: 0,
            unconvertible: 0,
        };

        let buffers = prepared.buffers.typed::<S>()?;
        let (inputs, outputs) = (&mut buffers.inputs, &mut buffers.outputs);
        inputs.begin(frames);
        outputs.begin(frames);
        inputs.copy_input(input, prepared.main_input, all_buses);
        // SAFETY: NativeBuffers owns all sample arrays and pointer tables, selected only after
        // verifying S is exactly f32/f64. They remain alive for the synchronous process call.
        let input_audio = unsafe {
            clack_host::process::audio_buffers::InputAudioBuffers::from_raw_buffers(
                &inputs.raw,
                frames as u32,
            )
        };
        // SAFETY: as for the inputs above, NativeBuffers owns every array and table, alive across
        // the process call.
        let mut output_audio = unsafe {
            clack_host::process::audio_buffers::OutputAudioBuffers::from_raw_buffers(
                &mut outputs.raw,
                frames as u32,
            )
        };
        let input_events = InputEvents::from_buffer(input_events_buffer);
        let mut output_events = OutputEvents::from_buffer(&mut output_events_buffer);
        let steady_time = prepared.steady_time;
        // The block goes to the plugin now; its dropped system messages do not.
        if undelivered_system > 0 {
            started.access_shared_handler(|shared| {
                shared.add_undelivered_system_messages(undelivered_system)
            });
        }
        let result = in_audio_context(|| {
            let processed = {
                let _audit = plughost_core::audit::plugin();
                let _floats = crate::float_mode::FlushToZero::enter();
                started.process(
                    &input_audio,
                    &mut output_audio,
                    &input_events,
                    &mut output_events,
                    Some(steady_time),
                    transport.as_ref(),
                )
            };
            processed.map_err(ClapError::Process)
        });
        if result.is_ok() {
            processor.access_shared_handler(|shared| {
                shared.forget_delivered(edits);
                shared.blocks.fetch_add(1, Ordering::Relaxed);
            });
        }
        prepared.steady_time = next_time;
        if processor
            .access_shared_handler(|shared| shared.tail_changed.swap(false, Ordering::Relaxed))
        {
            prepared.tail = read_tail(processor);
        }
        let (refused, unconvertible) = output_events_buffer.finish();
        prepared.refused += refused;
        if unconvertible > 0 {
            processor.access_shared_handler(|shared| {
                shared.add_unconvertible_output_events(unconvertible)
            });
        }
        result?;
        // Plugins push events in time order; the sort only enforces it.
        produced.sort_by_offset();
        outputs.copy_output(output, prepared.main_output, all_buses);
        Ok(())
    }
}
