# Code signing policy

Windows releases of LiveCraft (`livecraft.exe`, `livecraft-avx2.exe` and the installer) are to be signed
with Authenticode, so that Windows can tell who published them and that nobody changed them since.

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by
[SignPath Foundation](https://signpath.org/).

Until that signing is in place, releases are published unsigned and say so: every file name carries
`-unsigned` and the release notes start with a warning.

Apart from Authenticode, the checksums of each release are signed with a key that LiveCraft knows and that
is kept off GitHub. LiveCraft only installs an update by itself when that signature is valid. See
[docs/releasing.md](docs/releasing.md#the-update-key).

## What gets signed

Only programs built from this repository's own source, by the
[Release workflow](.github/workflows/release.yml) on GitHub-hosted runners, from a version tag on `main`.
Nothing built on a personal computer is signed (the checksums are signed on one, over files the workflow
built), and neither is any third-party program: FFmpeg, NDI and
OMT are not shipped with LiveCraft. How a release is built and checked is described in
[docs/releasing.md](docs/releasing.md).

## Team roles

- Committers and reviewers: [Nathan Bonnell (@Wiibleyde)](https://github.com/Wiibleyde), the repository's
  owner and only member with write access. Every change goes through a pull request into `main`, which a
  ruleset protects; changes from anyone else are reviewed by a committer before they are merged.
- Approvers: [Nathan Bonnell (@Wiibleyde)](https://github.com/Wiibleyde), who approves each signing request
  by hand.

Every team member uses multi-factor authentication on GitHub and SignPath.

## Privacy policy

LiveCraft has no account and no telemetry. It sends nothing to other networked systems unless the person
using it asks for it (a stream, a call, a network source or output, the remote control, a web page as
input), with one exception, which can be turned off:

- **Update check.** A few seconds after start, and at most once a day, LiveCraft asks GitHub's public API
  for the list of LiveCraft releases. The request carries the program's name and version and nothing about
  the person or their projects. GitHub sees the computer's IP address, as for any web page; see
  [GitHub's privacy statement](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement).
  It is turned off in Settings, About, "Check for updates at start".
- **Installing an update** only downloads anything when the person asks for it, from the same GitHub
  release.

The project website sets no cookies and has no analytics; its only outside request asks GitHub for the
latest release.

## Reporting a problem

If a file signed for LiveCraft looks wrong, or you think signing is misused, report it privately as
described in [SECURITY.md](SECURITY.md), and to [support@signpath.io](mailto:support@signpath.io).
