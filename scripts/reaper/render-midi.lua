-- Renders a Standard MIDI File through one instrument in REAPER, the way `plughost render
-- <instrument> song.mid out.wav` plays it, so that the two renders can be compared.
--
-- Run it from REAPER's Actions list (Actions > Show action list > New action > Load ReaScript).
-- It asks for the MIDI file, the instrument as REAPER's FX browser names it (for example
-- "VST3: plughost test synth"), the WAV file to write, the sample rate and the tail. It imports the
-- file into a new project tab, which it leaves open, and overwrites the WAV file. REAPER does not
-- open a MIDI file as a project, so it imports it as media: where REAPER asks how, import the
-- file's tempo map to the project, and keep its tracks in one multichannel item or expand them to
-- new tracks.
--
-- Like plughost, it plays every track of the file through one instance of the instrument, on the
-- tracks' own channels, with the file's tempo map, from the start to the end of the last track,
-- then renders the tail, with no normalizing, limiting, trimming or dither. plughost's tail runs
-- until the output falls silent (at most 30 seconds), REAPER's for the length given here, so
-- compare the two over the song and as much tail as both have. REAPER writes the WAV file with
-- its default WAV settings, 24-bit integers, as plughost does by default; give plughost the same
-- rate with `--sample-rate`. The message at the end names the instrument REAPER loaded, the tempo
-- at the start, the project's tempo and time signature markers, which are none where REAPER did
-- not import the tempo map, and the song's length, to check against the file and plughost's
-- render. REAPER loads a default preset the instrument has saved in REAPER, where plughost starts
-- from the plugin's own initial state unless `--state` gives one.

local TITLE = "Render a MIDI file through an instrument"
-- File: Render project, using the most recent render settings, auto-close render dialog.
local RENDER = 42230
-- File: New project tab.
local NEW_TAB = 40859

local function fail(message)
  reaper.ShowMessageBox(message, TITLE, 0)
end

local function ask()
  local ok, answers = reaper.GetUserInputs(
    TITLE,
    5,
    "MIDI file,Instrument,WAV file to write,Sample rate (Hz),Tail (ms),extrawidth=400,separator=|",
    "|VST3: |" .. reaper.GetProjectPath("") .. "/out.wav|44100|0"
  )
  if not ok then
    return nil
  end
  local midi, instrument, output, rate, tail = answers:match("^([^|]*)|([^|]*)|([^|]*)|([^|]*)|([^|]*)$")
  rate, tail = tonumber(rate), tonumber(tail)
  if not midi or midi == "" or instrument == "" or output == "" then
    fail("Give the MIDI file, the instrument and the WAV file to write.")
    return nil
  end
  if not rate or rate <= 0 or rate % 1 ~= 0 or not tail or tail < 0 then
    fail("The sample rate must be a whole number of hertz above zero, and the tail zero or more milliseconds.")
    return nil
  end
  if not reaper.file_exists(midi) then
    fail("No MIDI file at " .. midi)
    return nil
  end
  return { midi = midi, instrument = instrument, output = output, rate = rate, tail = tail }
end

local function render(job)
  -- Imported at the start of an empty project in a new tab, the file's tracks, on their own
  -- channels, are the project's tracks and no other project is changed. A file REAPER does not
  -- import leaves the tab empty.
  reaper.Main_OnCommand(NEW_TAB, 0)
  reaper.SetEditCurPos(0, false, false)
  reaper.InsertMedia(job.midi, 1)
  local tracks = reaper.CountTracks(0)
  local items = 0
  for index = 0, tracks - 1 do
    items = items + reaper.CountTrackMediaItems(reaper.GetTrack(0, index))
  end
  if items == 0 then
    fail("REAPER imported no MIDI items from " .. job.midi)
    return
  end
  if reaper.TrackFX_GetCount(reaper.GetMasterTrack(0)) > 0 then
    fail("The project's master track has effects, which plughost's render does not have.")
    return
  end

  reaper.InsertTrackAtIndex(tracks, false)
  local instrument = reaper.GetTrack(0, tracks)
  reaper.GetSetMediaTrackInfo_String(instrument, "P_NAME", "Instrument", true)
  if reaper.TrackFX_AddByName(instrument, job.instrument, false, -1) < 0 then
    fail("REAPER has no instrument named " .. job.instrument)
    return
  end
  -- Every track's MIDI, all channels kept as they are, and no audio, to the one instrument.
  for index = 0, tracks - 1 do
    local track = reaper.GetTrack(0, index)
    reaper.SetMediaTrackInfo_Value(track, "B_MAINSEND", 0)
    local send = reaper.CreateTrackSend(track, instrument)
    if send < 0 then
      fail("REAPER could not send track " .. (index + 1) .. " to the instrument")
      return
    end
    reaper.SetTrackSendInfo_Value(track, 0, send, "I_SRCCHAN", -1)
    reaper.SetTrackSendInfo_Value(track, 0, send, "I_MIDIFLAGS", 0)
  end

  local directory, name = job.output:match("^(.*)[/\\]([^/\\]+)$")
  if not directory then
    directory, name = reaper.GetProjectPath(""), job.output
  end
  name = name:gsub("%.[Ww][Aa][Vv]$", "")
  reaper.GetSetProjectInfo(0, "PROJECT_SRATE_USE", 1, true)
  reaper.GetSetProjectInfo(0, "PROJECT_SRATE", job.rate, true)
  reaper.GetSetProjectInfo(0, "RENDER_SETTINGS", 0, true)
  reaper.GetSetProjectInfo(0, "RENDER_BOUNDSFLAG", 1, true)
  reaper.GetSetProjectInfo(0, "RENDER_CHANNELS", 2, true)
  reaper.GetSetProjectInfo(0, "RENDER_SRATE", job.rate, true)
  reaper.GetSetProjectInfo(0, "RENDER_TAILFLAG", 2, true)
  reaper.GetSetProjectInfo(0, "RENDER_TAILMS", job.tail, true)
  reaper.GetSetProjectInfo(0, "RENDER_ADDTOPROJ", 0, true)
  reaper.GetSetProjectInfo(0, "RENDER_NORMALIZE", 0, true)
  reaper.GetSetProjectInfo(0, "RENDER_DITHER", 0, true)
  reaper.GetSetProjectInfo_String(0, "RENDER_FORMAT2", "", true)
  reaper.GetSetProjectInfo_String(0, "RENDER_FILE", directory, true)
  reaper.GetSetProjectInfo_String(0, "RENDER_PATTERN", name, true)
  reaper.GetSetProjectInfo_String(0, "RENDER_FORMAT", "evaw", true)
  local _, targets = reaper.GetSetProjectInfo_String(0, "RENDER_TARGETS", "", false)
  local written = targets:match("^[^;]+")
  if not written then
    fail("REAPER names no file to render to " .. job.output)
    return
  end
  -- An earlier render's file would pass for this one's.
  os.remove(written)

  reaper.Main_OnCommand(RENDER, 0)
  if not reaper.file_exists(written) then
    fail("REAPER wrote no file to " .. written)
    return
  end
  local _, loaded = reaper.TrackFX_GetFXName(instrument, 0, "")
  -- The project's tempo in quarter notes; the divided tempo doubles it in /8 time signatures.
  local _, _, tempo = reaper.TimeMap_GetTimeSigAtTime(0, 0)
  reaper.ShowMessageBox(
    string.format(
      "Wrote %s\nthrough %s\nat %.6g quarter notes a minute from the start, with %d tempo and time signature markers, for %.6f seconds before the tail",
      written,
      loaded,
      tempo,
      reaper.CountTempoTimeSigMarkers(0),
      reaper.GetProjectLength(0)
    ),
    TITLE,
    0
  )
end

local job = ask()
if job then
  render(job)
end
