# Architecture

```text
 sources ──► frames ──► mixer ──► program ──► window
 (ffmpeg,               (layers,       └─────► encoders (ffmpeg): files, streams
  browser,               effects,
  generators)            transitions)
                          ▲
 buttons, shortcuts, ─► functions ─► desk state
 remote control, scripts
```

Every source runs on its own thread and publishes its latest frame. The mixer thread reads those frames
at the output rate and composes what is needed. The window only reads shared state and sends commands,
so a slow window cannot hold up the show.

## One clock

The picture loop, the sound loop and every encoder read one clock (`clock.rs`). Each tick of a loop
stands for a fixed time on it, and what the tick makes is stamped with that time. An encoder places
pictures and sound by their stamps from the moment it started, not by counting what arrived: a late
tick or a full queue costs a repeated picture, a lost block a moment of silence, and the two never
drift apart. Network inputs (`playout.rs`) are the exception to following the sender's clock: their
pictures and sound are each counted as they arrive (picture n at n / fps, sound frame m at m / 48000)
and played at a position that runs behind the newest of both by a latency just above the longest
hold-up lately, so both come out together whatever the sender's muxing. That position and our clock
are the same `clock::now`; the sound loop steers its drift to it, and the picture shown is the one
nearest it (the latest at or before half a frame after it), so picture and sound are within half a
frame either way. The pictures waiting are capped to the latency held plus half a second of pictures
(at most 1 GiB each input); past that the oldest not yet shown are dropped.
Sound from a microphone, an NDI or OMT sender or a video call guest (heard at the pace of the browser
receiving the call) runs on that device's clock, not ours: the sound loop learns how fast each one runs and
plays it at that speed, keeping what waits near 10 ms, so a fast device does not fall further and further
behind the picture, which these sources show as it arrives. The speed is played through a cubic resampler
(`Smooth`, in `drift.rs`) whose read position moves a fraction of a frame per output frame, not a whole frame more or less in
a block, which would add a step to a tone each time; so a tone keeps its pitch and its shape. The speed moves
by a few dozen ppm at a time and is followed up to a frame a block (about 0.1 %) for a device; a device
further off is cut back to the margin now and then, or given it back as a moment of silence. A network stream
read by ffmpeg is played by stream time instead (see above). The sound loop keeps its sound at that play
position, and follows the sender's speed up to 3 frames a block (about 0.3 %), as senders are further off than
devices; sound is cut only where the position skips far ahead. When the network or the page holds up an NDI or
OMT sender or a guest, its pictures stop, then jump to the latest: the sound that comes late is skipped the
same way, as much as the silence played meanwhile, so the two stay together instead of the sound trailing for
a minute; sound lost on the way is not made up for. A burst of a quarter of a second beyond its usual level is
cut back as it lands. A block of sound is made at the start of the time it stands for and a picture after it
is composed, so at any moment the sound is ahead. A stopped recording therefore keeps being fed, out of sight,
until both reach the first picture boundary after the stop; only what fails to come within a second is padded.
Closing the program waits for that, and for every file still being finished; replay exports get 15 seconds, then
what is not whole is removed. Streams stop at once.

## Files

| File | Holds |
| --- | --- |
| `model.rs` | Everything that is saved: inputs, settings, the project. Also the counts of buses, overlay channels and stingers, and `Input::links`, the one list of the inputs an input points to; closing, appending, `desk::shown_by` and the mixer's picture fingerprint each pick the kinds of link they follow |
| `desk.rs` | What the buttons mean: preview, program, transitions, overlays. No threads and no clock: every action that starts something in time is given the time |
| `engine.rs` | Starts the threads, owns sources and outputs |
| `mixer/` | The video loop: what to compose, and reusing what has not changed. `mod.rs` works out the plan and the output's fingerprint, and holds the picture pools and delays; `render.rs` draws inputs, mixes, sets, layers and overlays, at the output's size or a card's; `cards.rs` makes the input cards, a few each tick, with the same drawing at card size; `video_loop.rs` runs the tick and the playlist; `fanout.rs` hands the program out to preview, routes and outputs, and makes a route's picture once a tick however many screens and outputs show it (a multiview for a network output as often as on a screen); `multiview.rs` draws the multiview; `tests.rs` holds the tests |
| `triggers.rs` | What the desk asks of the running inputs, and the triggers: on an event or a playing time, each after its delay; one that fails says why |
| `canvas.rs` | The steps of composing, which the processor and the graphics card both follow |
| `frame.rs`, `fx.rs`, `transitions.rs` | Pixels on the processor: blending, scaling, colour, keys, effects. `fx.rs` also lists an input's processing steps and a key's settings, which the card follows too |
| `shape.rs` | Shape masks: what a rounded rectangle or an ellipse keeps of a picture, and where its border lies. `gpu.wgsl` repeats its sums |
| `gpu/`, `gpu.wgsl` | Pixels on the graphics card, with the same arithmetic. `mod.rs` is the painter; `device.rs` opens the card; `work.rs` gathers its commands, pictures and uploads; `readback.rs` brings pictures back; `canvas.rs` composes; `process.rs` applies an input's settings |
| `cache.rs` | Small caches: keys by a shared value's address, and maps that start afresh when full |
| `nv12.rs` | Pictures as encoders take them: NV12 planes in BT.709, made on the card or the processor |
| `sets.rs` | Virtual sets: built-in decors and camera moves; the mixer composes them |
| `sources/` | Live inputs. `mod.rs` starts one and picks how it runs, and keeps a source that panics from freezing silently; `rt.rs` is what an input shares with the mixer, and `Transport`, how the desk asks it to play, pause, move or jump; `ring.rs` its sound queue; `pipe.rs` what ffmpeg pipes and the filters that fit it; `decoder.rs` one ffmpeg run of an input and reading its pictures; `ffmpeg_log.rs` reading ffmpeg's log; `capture.rs` cameras, cards and streams through ffmpeg, restarted when lost; `synth.rs` the generated inputs (tone, clock, photos, ticker, countdown, titles, telestrator, system sound) and the item viewer photos and slides share; `audio_in.rs` sound devices |
| `playback.rs`, `browser.rs`, `dvd.rs` | Where pictures and sound come from |
| `capture_mode.rs` | The video modes a DirectShow camera lists (Windows only): which one to open at the show's size and rate, the picker's list, and the retry with no options |
| `file_sound.rs` | A file's sound, decoded by an ffmpeg of its own; choosing other channels starts that one again alone, at the place being heard |
| `channels.rs` | Which channels of its source an input plays: picking two among all, ffmpeg's filters for it, and how many the source has. NDI, OMT and system sound come with every channel; a stream or a device is read with 16 once channels are chosen, so that changing them opens nothing again |
| `decode.rs` | Which files and streams the graphics card decodes |
| `deinterlace.rs` | Deinterlacing cameras, streams and files: off, on, or only the pictures found or said to be interlaced |
| `call.rs` | Video calls: the guest's link and page, and the call received in the windowless browser |
| `slides.rs` | Presentations, turned into one picture per slide by PowerPoint or LibreOffice |
| `clock.rs` | The shared clock: pacing the loops, placing pictures and sound in encoders |
| `drift.rs` | Keeping live sound in step with the clock: each device's speed learnt and played at (`Drift`, `Smooth`) |
| `tone_check.rs` | Whether a stretch of sound is the test tone, for the live check and the drift tests |
| `playout.rs` | Network inputs played by stream time: the play position, its latency, and the picture queue (capped in bytes) |
| `audio.rs`, `dsp.rs`, `pcm.rs` | The sound loop, buses and per-input processing; sound as 16-bit samples through pipes and sockets |
| `plugins.rs`, `clap.rs` | CLAP plug-ins: finding, running and saving them. Their own thread starts, saves and shows them; the sound thread only runs blocks, without waiting on a lock. Tests build `fixtures/clap-test-gain` |
| `output.rs`, `outputs.rs` | One encoder, starting and stopping them, and restarting a dropped stream (2 s, 5 s, then every 10 s, with the settings it started with; it gives up on an error that cannot heal, as a refused key or a bad address). `outputs.rs` holds every running encoder in one registry (`Outputs`), which the loops feed through; an output that fails is looked into on a thread of its own, never on the loops |
| `srt.rs` | The srt:// address of a stream destination: its stream id and passphrase kept apart, put back for ffmpeg, and hidden in what it says; what is refused before starting |
| `fault.rs` | What an output's ffmpeg log says went wrong: one table of words, telling the card's encoder from the destination, the line worth showing, and what waiting cannot heal |
| `hwenc.rs` | The graphics card's H.264 encoders: which one works here, found by a test encode, and falling back to libx264 |
| `outsize.rs` | Each output's own size and frame rate: whole divisions of the rate, and the processor's scaling. Recordings and streams are made smaller on the card; SRT outputs, a recording per input and editing-profile recordings stay at the project's size and take only a division of the rate |
| `netvideo.rs`, `ndi.rs`, `omt.rs`, `net_out.rs`, `net_outs.rs` | NDI and OMT in and out; runtimes loaded on first use, never shipped. `net_out.rs` is one source being sent, on a thread of its own; `net_outs.rs` the project's list of up to eight, each with its route and sound: starting and stopping them one by one, reading the two outputs projects had before the list, and still writing those for an earlier LiveCraft |
| `replay.rs`, `replay_functions.rs`, `replay_export.rs` | Instant replay: the session, its moments, the offset of each angle and what playing one shows; its named functions and its part of the XML state; moments as files, one angle at a time, encoded again so each begins on its first picture |
| `script_lines.rs` | Line scripts (`API.Function(...)`, `Sleep`, loops); a failed call is reported and ends the script |
| `scripting.rs` | Rhai scripts: the desk's functions in a Rhai engine with limits (sizes, and the work allowed between two sleeps), stopped at any step, and the editor's check, kept by the code's hash; the stop and sleep both script languages share |
| `datasource.rs` | Titles linked to a CSV or text file, each file read once a second |
| `production_clock.rs` | What the two production clocks show, for the desk, the XML state and the Production Clock input, drawn with the message for the presenter |
| `ptz.rs` | PTZ camera control over VISCA |
| `delay.rs` | Video Delay: the pictures and sound kept to show an input again later; the mixer and the sound loop feed it |
| `functions.rs`, `api.rs` | Named functions, read once by name into `Function` from one table, with the arguments every caller reads the same way (`Args::from_pairs`); HTTP and TCP remote control, also https for guests |
| `vmix_import.rs` | Reading `.vmix` projects |
| `secret.rs` | Sealing secrets in the session file |
| `update.rs` | Whether a newer version is out: one request to GitHub's releases, at most once a day |
| `install.rs` | Installing a newer version from LiveCraft: download, signature of the checksums, SHA-256, then the installer |
| `platform.rs`, `platform/` | What differs between Windows, Linux and macOS: capture devices, ending child processes, screens, browser, folders, the key that seals secrets, the private channel between starts, the system language, optical drives, the handle count, loading the NDI/OMT runtimes, plug-in editor windows, and the installer's "running" mark |
| `instance.rs` | One window per person: a later start, such as a double-clicked project, hands its project to the window already open and ends |
| `ui.rs`, `ui/`, `widgets.rs` | The window |
| `i18n.rs`, `locales/` | Interface text: `t!("key")` reads it from one catalog per language |
| `selftest.rs`, `playtest.rs`, `calltest.rs`, `delaytest.rs`, `channeltest.rs` | `--selftest`: real end-to-end checks |
| `soak.rs` | `--soak`: a whole show left running, with memory, timing and outputs watched |
| `livecheck.rs` | `--livecheck`: a virtual camera and microphone streamed to a local server and read back |

## Processor or graphics card

The mixer composes through `canvas.rs`, written once for both. With a suitable graphics card (DirectX 12,
Vulkan or Metal, not a software emulation) the card does the work; otherwise, or if the card reports an
error, the processor does, and Settings, Format says which. Each new source frame is uploaded once.
Only pictures needed in memory come back: the output, for the encoders and the window, is sent back
while the preview is composed, and is collected before the outputs need it. Recordings and streams that
take NV12 get it made on the card: a third of the bytes come back, and ffmpeg has nothing to convert.
An encoder started while the processor composes is fed RGBA instead, so the conversion stays in ffmpeg.
Blurs and sharpening stay on the processor. Both sides do the same arithmetic, and `mixer_gpu_tests.rs`
checks that they agree.

On the card, a decoder's ffmpeg pipes NV12 (1.5 bytes a pixel, no conversion in ffmpeg) and the card makes
the RGBA where it draws; on the processor, or before the mixer has said it composes on the card, inputs pipe
RGBA as before. The inputs are told the card is composing only once it has opened (not while it is still
starting, and not once it is refused or lost). An input running when that changes restarts once to pipe what
the compositor now works on: a live capture at its next picture, a file at the same position.
Pictures with alpha stay RGBA.

## Doing less

- A picture is only redone when something in it changed, tracked by a fingerprint per input.
- Cards are composed at card size and never touch full-size compositing.
- Sources know whether anyone is watching. A web page off air sends about two pictures a second.
- Big buffers are reused, because fresh memory costs more than the work done on it.
- A LUT is reduced to fit the processor's fast memory and applied without branches.
- On the graphics card, pictures and the buffers bringing them back are reused the same way.
- Decoded pictures reach the card as NV12, a third of RGBA's bytes, and ffmpeg skips its conversion to RGBA.
- Files heavier than 1080p60, or of 20 Mbit/s and more, and network streams are decoded by the
  graphics card (D3D11). Smaller files stay in software, where they start and seek half a second
  sooner. A card that fails to open, ends a file early or goes quiet on a stream hands over to
  software, which carries on from the same place.

- Each replay camera is a libx264 encoder of its own, fed RGBA. With sixteen 1080p30 inputs on a Ryzen 7 5800X
  and an RTX 4070, two kept up, four already made ticks late, and eight held the whole desk back.

## Rules worth keeping

- Pixels are RGBA with premultiplied alpha. Only the pipes to encoders carry NV12.
- Sizes in saved data are fractions of the frame, so projects survive a change of format.
- Replay marks are moments of the show, not positions in a file. Every encoder logs when each picture it
  wrote was taken, so a file that lost pictures still finds the right one. An angle's offset is kept by
  input and moves the moment on that angle alone, wherever it becomes pictures: playing and exporting.
- The desk can be tested without a window, and the window with real clicks in `ui/tests.rs`.
