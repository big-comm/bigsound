# Microphone filter

The engine that cleans the microphone before any program records it, and the voice filter for the sound you hear: the documents of `crates/biglinux-microphone`, its Plasma applet and its research.

What each control does for a person is in BigSound's window guide, [Falar](../usuario/janela.md#falar) and [Os filtros do microfone](../usuario/janela.md#os-filtros-do-microfone); the requirements and the package are in the [root README](../../README.md).

## Documents

| Document | Answers |
| --- | --- |
| [architecture.md](architecture.md) | The processes, the settings file and its lock, how a change reaches the graph, the echo canceller, the voice filter, latency |
| [cli.md](cli.md) | Every command of `biglinux-microphone-cli`, its exit statuses and the setting each `set` key writes |
| [CONTRIBUTING.md](CONTRIBUTING.md) | The code map, the invariants a change keeps and the checks to run |
| [development.md](development.md) | Running the engine from the source tree |
| [testing.md](testing.md) | What the automated tests prove and what they cannot |
| [testing-native.md](testing-native.md) | Checking the native denoiser plugins on a machine |
| [packaging.md](packaging.md) | What the package installs for the filter and what its hooks never touch |
| [translations.md](translations.md) | The catalogs, how they are refreshed and which ones ship |
| [security.md](security.md) | How to report a vulnerability |
| [support.md](support.md) | What to send with a problem report |
| [research/](research/) | Dated measurements behind the choice of models; check the code before citing them |

## Licenses

The engine is GPL-3.0-or-later, as BigSound. `crates/biglinux-microphone/LICENSE-MIT` covers the ported model contracts and `crates/biglinux-microphone/src/subprocess/LICENSE` the subprocess module.
