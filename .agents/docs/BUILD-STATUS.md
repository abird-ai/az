# Build status

Use the [development commands](../../README.md#develop-on-x86_64-linux). Record
results against the relevant revision in the owning plan's TODO. A pass at one
level is not evidence for the next.

| Check                                                                  | What it establishes                                                                       |
| ---------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| Standalone `fleet graph` with a local manifest                         | Selection, ordering and declared authority, not live readiness                            |
| Locked Cargo workspace tests                                           | Exercised Rust behavior on the test host, not the packaged launchers                      |
| Flake checks and [consumer tests](../../lib/tests)                     | Evaluated exports and built checks on the selected system                                 |
| Installed native tests                                                 | Worker and adapter admission on a suitable Linux host; sandbox refusals do not substitute |
| [Local rehearsal](../../README.md#rehearse-a-compatibility-release)    | Packaging and synthetic consumer acquisition with disposable trust                        |
| [Release qualification](../../README.md#prepare-and-qualify-a-release) | The specified published revision and download path, not every consumer's lock or access   |

Do not infer a deployment from a successful build, a signed artifact, an updated
pin or a controller request. Confirm the target's installed state and health
separately under the consumer's authority.
