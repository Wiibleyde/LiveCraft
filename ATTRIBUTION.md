# Attribution

LiveCraft stands on other people's work.

## Bundled in the program

| Component | Used for | License |
| --- | --- | --- |
| Ubuntu Light font, through `epaint_default_fonts` | Text in titles and the clock when no installed font is chosen | Ubuntu Font Licence 1.0 |
| RNNoise by the Xiph.Org Foundation, through its Rust port [`nnnoiseless`](https://github.com/jneem/nnnoiseless), trained network included | Noise suppression | BSD-3-Clause, [below](#rnnoise-and-nnnoiseless) |
| Other egui default fonts, through `eframe` | The interface | OFL 1.1 and Ubuntu Font Licence 1.0 |

## In the Windows installer

| Component | Used for | License |
| --- | --- | --- |
| [Inno Setup](https://jrsoftware.org/isinfo.php) setup and uninstaller programs, by Jordan Russell and Martijn Laan | Installing and removing LiveCraft | Inno Setup License (permissive) |

## Rust crates

The direct dependencies are listed in `Cargo.toml`. All crates in `Cargo.lock`
are available under permissive terms (MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0,
Unicode-3.0, CC0-1.0 or Unlicense), with one exception: `smartstring` 1.0.1 is
under the Mozilla Public License 2.0 (MPL-2.0). It is used unmodified, as a
dependency of `rhai`, and its source is at <https://crates.io/crates/smartstring>. Where a crate offers a choice that includes a copyleft
license (`r-efi`, `self_cell`), LiveCraft uses it under its MIT or Apache-2.0 option.
`webpki-root-certs` (CDLA-Permissive-2.0) is listed only because `rustls-platform-verifier`
needs it on WebAssembly; it is never built into LiveCraft.

To list them with their licenses:

```sh
cargo metadata --format-version 1
```

## Run alongside, not bundled

| Program | Used for | Note |
| --- | --- | --- |
| [FFmpeg](https://ffmpeg.org) | Decoding, capture, encoding, recording, streaming | Started as a separate process. Installed by the user, under its own license. |
| Microsoft Edge or Google Chrome | Web page and video call inputs | Started as a separate process with no window. |
| CLAP plug-ins | Sound treatment on inputs and buses | Installed by the user, under their own licenses, and loaded by LiveCraft. The CLAP interface itself is MIT; LiveCraft reaches it through the `clap-sys` crate. |
| NDI runtime (Vizrt NDI AB) | NDI inputs and output | Proprietary. Loaded at run time from the user's NDI Tools installation, never shipped. Bindings written from the public SDK documentation at docs.ndi.video. NDI® is a registered trademark of Vizrt NDI AB. |
| [libomt and libvmx](https://github.com/openmediatransport) | OMT inputs and output | MIT. Loaded at run time from beside the program or the `PATH`, not shipped. Bindings written from the public `libomt.h`. |
| [Softcam](https://github.com/tshino/softcam) | The virtual camera of `--livecheck` | MIT. Built from its sources by `scripts/livecheck-tools.ps1` and loaded at run time; not shipped. |
| [MediaMTX](https://github.com/bluenviron/mediamtx) | The local streaming server of `--livecheck` | MIT. Downloaded by `scripts/livecheck-tools.ps1`; not shipped. |
| [VB-CABLE](https://vb-audio.com/Cable/) | The virtual microphone of `--livecheck` | Donationware by VB-Audio, installed separately; not shipped. |

## In the source only, for tests

| Component | Used for | License |
| --- | --- | --- |
| `fixtures/speech.wav`: three seconds of "After Love" by Sara Teasdale, read for [LibriVox](https://archive.org/details/spc266_2508_librivox) | The test of the noise suppression | Public domain |

## Design references

- The public vMix documentation, for what the features do and for the names of
  the shortcut functions and the remote control API.
- [OBS Studio](https://github.com/obsproject/obs-studio), for ideas on doing less
  for what nobody is watching. OBS is GPL-2.0: ideas only, no code came from it,
  and none may. See [CONTRIBUTING.md](CONTRIBUTING.md).

## RNNoise and nnnoiseless

```text
Copyright (c) 2020, Joe Neeman
Copyright (c) 2017, Mozilla
Copyright (c) 2007-2017, Jean-Marc Valin
Copyright (c) 2005-2017, Xiph.Org Foundation
Copyright (c) 2003-2004, Mark Borgerding

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of the Xiph.Org Foundation nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```
