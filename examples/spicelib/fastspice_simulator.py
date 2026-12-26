"""FastSpice CLI adapter for spicelib.sim.SimRunner (netlists only)."""

import subprocess
from pathlib import Path
from typing import ClassVar

from spicelib.sim.simulator import Simulator, SpiceSimulatorError, run_function


class FastSpice(Simulator):
    spice_exe: ClassVar[list[str]] = ["fastspice"]
    process_name = Simulator.guess_process_name(spice_exe[0])

    @classmethod
    def valid_switch(cls, switch, switch_param=""):
        if switch in ("--lib", "--jobs", "--jobs-mem", "--notices") and switch_param:
            return [switch, str(switch_param)]
        if (
            switch in ("--stats", "--raw-double", "--no-ltspice-lib")
            and not switch_param
        ):
            return [switch]
        raise ValueError(
            f"Unsupported FastSpice option or argument: {switch} {switch_param}"
        )

    @classmethod
    def run(
        cls,
        netlist_file,
        cmd_line_switches=None,
        timeout=None,
        stdout=None,
        stderr=None,
        cwd=None,
        exe_log=False,
    ):
        if not cls.is_available():
            raise SpiceSimulatorError(
                "Install the fastspice CLI or use FastSpice.create_from(path)"
            )
        path = Path(netlist_file)
        if path.suffix.lower() == ".asc":
            raise ValueError("Export the schematic as an LTspice netlist first")
        cmd = [*cls.spice_exe, "-b", str(path), *(cmd_line_switches or [])]
        if exe_log:
            log = (Path(cwd or ".") / path).with_suffix(".exe.log")
            with log.open("wb") as stream:
                return run_function(cmd, timeout, stream, subprocess.STDOUT, cwd)
        return run_function(cmd, timeout, stdout, stderr, cwd)
