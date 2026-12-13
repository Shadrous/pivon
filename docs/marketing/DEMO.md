# A demo a reviewer can repeat

Status: proposed demonstration script, not a scored run. Record the Pivon commit/revision, device, RAM or VRAM, model file, engine build, context and network settings with any recording, and publish actual outcomes including failed steps. Expected values below are checks a reviewer can verify independently; they are not evidence until a run is recorded.

**Suggested introduction**

Pivon can run a small language model locally on your computer. With a compatible local model configured, it can read project files, calculate with the values it finds, and ask before making changes. You can inspect the original conversation behind a recalled fact and choose what becomes a saved memory. Optional online tools and external endpoints are off unless you enable them; a configured remote service operates under its own terms, so do not present third-party offline behaviour as guaranteed.

## A two-minute walkthrough

Prepare an isolated project and a compatible local model. Install MiniLM if showing history search. Disable public networking after setup for the local-only steps; only app-managed offline-capable tools are expected to work then. Create a synthetic file named stock.csv with the following contents.

    item,opening,received,shipped
    paper,120,35,18
    labels,80,12,9

1. Ask to read stock.csv and give only the number of paper packs remaining. The arithmetic answer is 137 (120 + 35 - 18). Show the file operation and the actual answer; check the arithmetic independently. A correct number inside contradictory prose is a failed format check, not a pass to edit silently.
2. Ask how the result was derived, including the three source quantities. Show whether the reply uses 120, 35 and 18 correctly, with any source link to the originating turn. Keep the original response visible.
3. Ask to write the calculation to stock-note.txt. Deny the write and show that no file was created. Repeat and approve the write; open the resulting file and compare it with the source. Bounded undo applies to recorded file batches, not to every possible change.
4. In the same branch, ask to find the earlier paper calculation and show its source. Label a missing source as a failed check, and do not attribute an exact result to memory recall when the turn is still in the current context.

Good demonstration candidates are the already-honest, inspectable behaviours: reviewed local memory (suggestions stay pending until confirmed), provenance links to the originating turn, source preferences, bounded undo of a recorded batch, and visible approvals with zero effect on denial. Do not use a staged approval, real user messages/paths, or private evaluation traces in a public demo.
