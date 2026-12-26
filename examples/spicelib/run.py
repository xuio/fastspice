"""Run a netlist via spicelib and check the waveform that its RawRead returns."""

from pathlib import Path
from tempfile import TemporaryDirectory

from fastspice_simulator import FastSpice
from spicelib import RawRead, SimRunner

deck = Path(__file__).resolve().parents[1] / "batch-simulation/nominal.net"
with TemporaryDirectory() as work:
    runner = SimRunner(simulator=FastSpice, output_folder=work)
    raw, log = runner.run_now(deck, exe_log=True)
    if not raw or not log:
        raise SystemExit("Simulation failed")
    wave = RawRead(raw, dialect="ltspice").get_trace("V(out)").get_wave()
    if not 0.94 < wave[-1] < 0.96:
        raise SystemExit(f"Unexpected final voltage: {wave[-1]}")
    print(f"Final voltage {wave[-1]:.4f} V")
