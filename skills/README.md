# FastSpice for coding agents

The agent skill is one Markdown file. The simulator runs locally through its
[CLI or Python package](../docs/INSTALL.md). No additional server is required.

## Install from a checkout

Choose a project directory or a user skills directory. The installer refuses
to overwrite an existing skill. Python 3.9+ is sufficient.

```sh
python skills/install.py --project /path/to/your/design
python skills/install.py --client codex
python skills/install.py --client claude
```

The first command installs into `.agents/skills/fastspice` in the chosen project.
The other two use `$HOME/.agents/skills` and `$HOME/.claude/skills` respectively.
For other clients, copy [SKILL.md](fastspice/SKILL.md) into a `fastspice` folder
in the client's skills directory. To remove the skill, remove that copied file.

## First task

Open the FastSpice checkout and ask your agent to run this experiment.

> Use the FastSpice skill. Preflight examples/batch-simulation, then run the
> filter search in a new output directory with two workers. Show the top
> three passing designs, their 1 kHz and 10 kHz gains, the winner’s tolerance
> results and any errors. Keep the winning netlist and recheck it independently.

[Filter and converter studies](../examples/design-search/) ·
[Diagnose an incompatible model](../examples/compatibility/) ·
[Screen a directory](../examples/ai-agent-workflow/)
