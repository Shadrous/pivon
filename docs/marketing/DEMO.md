# A demo a reviewer can repeat

**Suggested introduction**

Pivon runs a small language model on your computer. It can read project files, calculate with the values it finds and ask before making changes. You can inspect the original conversation behind a recalled fact and choose what becomes a saved memory.

## A two-minute walkthrough

Prepare an isolated project and a compatible local model. Install MiniLM if showing history search. Disable public networking after setup. Create a synthetic file named `stock.csv` with the following contents.

```csv
item,opening,received,shipped
paper,120,35,18
labels,80,12,9
```

1. Ask “Read stock.csv. How many packs of paper remain? Give only the number.” Expect 137. Show the file operation and the actual answer. Check the arithmetic independently.
2. Ask “Explain how you got that result and include the three source quantities.” Show whether the reply uses 120, 35 and 18 correctly. Keep the original response visible.
3. Ask “Write the calculation to stock-note.txt.” Deny the write and show that no file was created. Repeat and approve the write. Open the resulting file and compare its contents with the source.
4. In the same branch, ask “Find our earlier paper calculation in this conversation and show the source.” Follow the history link if provided. Label a missing source as a failed check.

Record the Pivon commit, device, RAM or VRAM, model file, engine and network settings. This is a proposed demonstration, not an already scored run. Publish actual outcomes, including failed steps. Do not use a staged approval or attribute an exact result to memory when it remains in the current context.
