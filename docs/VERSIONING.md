# Versioning policy

schachtel has one version number for everything it ships: the plugins (CLAP, VST3, AU), the
standalone app, the preset importer and the factory presets. It follows `major.minor.patch`.

| Part | Goes up when | Examples |
|---|---|---|
| **Major** (2.0.0) | the compatibility freeze breaks | a parameter is removed, or its range, options or default change; presets saved by the new version can't be read by older ones; a plugin ID changes; an existing preset sounds audibly different, and that isn't a bug fix |
| **Minor** (1.1.0) | something is added and nothing breaks | new parameters, features or engines; new optional fields in the preset format |
| **Patch** (1.0.1) | bugs are fixed | crash and playback fixes; a fix that changes the sound is called out in the release notes |

What the freeze covers is listed under "Compatibility freeze" in
[CONTRIBUTING.md](../CONTRIBUTING.md).

## Before 1.0

- **0.2.0** is the public beta. The freeze applies from this version on.
  Changes are listed in [CHANGELOG.md](../CHANGELOG.md).
- **0.2.x** releases carry the fixes made during the beta.
- **1.0.0** is tagged after at least 14 days of public beta, 7 of them without a new blocker,
  with every automated check green and the maintainer's DAW tests passed (details in issue #29).

Every release has notes listing what changed, with sound-changing fixes marked. The crates are not
published to crates.io.
