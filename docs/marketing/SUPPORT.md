# Support Pivon

## Project brief

Pivon brings local models, project files and reviewed conversation memory into one Rust desktop application, with a CLI sharing the same chat runtime so contributors can exercise a real product path on a disposable profile. The first audience is people working with private documents on consumer computers who want to inspect sources and control file changes. Local inference and approved offline-capable tools can run with managed online routes disabled; configured remote models, web search and third-party MCP/skill services are optional, endpoint-dependent, and not guaranteed offline behaviour.

## Where help would make a difference

| Partner | Concrete contribution | Evidence to return |
|---|---|---|
| Hardware lab or individual tester | Repeat the [file walkthrough](DEMO.md) on Apple Silicon or a Windows GPU in the 4-12 GB target range (fit still depends on model, context, driver and concurrent load; the 4 GB floor is unverified pending a physical Windows/NVIDIA check). | Device and model configuration, completion time, memory use if available, and each step outcome |
| Design partner | Provide a recurring document workflow with synthetic inputs, a known correct result and an action that must require approval. | A before-and-after comparison with human corrections and any unintended changes recorded |
| Research partner | Evaluate multilingual source retrieval and answer grounding across restart, branch changes and deletion. | Separate counts for retrieval, source correctness, abstention and deleted facts resurfacing, each with its denominator |
| Financial or infrastructure sponsor | Fund reproducible hardware checks and maintenance of the shared CLI and desktop runtime. | A published test matrix and reproducible issues tied to the tested revision |

## Suggested outreach

We are building Pivon, an open-source local assistant for everyday document work. We are looking for partners who can help verify it on ordinary computers. Could your team share a synthetic example of a recurring task or provide time on a test device? We can agree on the expected result and approval boundaries before the run, then share the outcomes and failures.

[Project repository](https://github.com/Shadrous/pivon) · [Evidence and limitations](EVIDENCE.md) · [Build guide](../BUILD.md)

Use the repository for public, sanitized feedback. Do not request private documents or promise deployment dates, audited security, absolute privacy, unlimited recall, universal rollback, or guaranteed hardware compatibility. Pivon forgets by deletion within its own stores and indexes, but exported files, backups and independent copies are outside that claim.
