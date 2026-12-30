"""fastspice.settle: many runs from one saved state."""
import math
import re
import subprocess
import sys

import pytest

import fastspice

np = pytest.importorskip("numpy")

BUCK = """* synchronous buck, 100 kHz
.param Vs=12
Vin vin 0 {Vs}
Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)
S1 vin sw gate 0 SWH
S2 sw 0 0 gate SWL
L1 sw out 100u Rser=50m
C1 out 0 10u
R1 out 0 5
.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)
.model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)
.tran 0 20m 0 100n
.meas tran vend FIND V(out) AT=50u
.end
"""

RC = """* RC
V1 in 0 1
R1 in out 1k
C1 out 0 1u
.tran 0 1m uic
.end
"""


@pytest.fixture
def buck(tmp_path):
    p = tmp_path / "buck.net"
    p.write_text(BUCK)
    return p


@pytest.fixture
def rc(tmp_path):
    p = tmp_path / "rc.net"
    p.write_text(RC)
    return p


def bits(r):
    return {n: np.asarray(v).tobytes() for n, v in r.vectors.items()}


def test_settle_and_go_on(buck):
    s = fastspice.settle(buck)
    assert s.period == pytest.approx(10e-6)
    assert 10e-6 < s.time < 20e-3
    assert s.v("out") == pytest.approx(5.9, abs=0.15)
    assert s.i("L1") == pytest.approx(s.v("out") / 5, abs=0.5)
    r = s.run(100e-6)
    t, v = r.vectors["time"], r.vectors["V(out)"]
    assert (t[0], t[-1]) == (0.0, pytest.approx(100e-6)) and v.dtype == np.float64
    assert r.tstart == s.time
    assert v[0] == pytest.approx(s.v("out"), rel=1e-9)
    # settled: the next periods are like the ones before; .meas counts from the state too
    assert np.ptp(v) < 0.2
    assert r.meas["vend"] == pytest.approx(np.interp(50e-6, t, v), rel=1e-6)
    assert r.state.time == pytest.approx(s.time + 100e-6)
    assert r.state.v("out") == pytest.approx(v[-1], rel=1e-9)
    with pytest.raises(KeyError):
        s.v("nowhere")


def test_any_order_and_thread_count_gives_the_same_bits(buck):
    s = fastspice.settle(buck, at=1e-3)
    runs = [dict(params={"R1": r}) for r in (6, 4, 3, 2, 1)] + [dict(params={"L1": 47e-6}), {}]
    one = [bits(s.run(100e-6, **r)) for r in runs]
    for jobs in (1, 4):
        assert [bits(r) for r in s.run_many(runs, tstop=100e-6, jobs=jobs)] == one
    back = s.run_many(runs[::-1], tstop=100e-6, jobs=3)
    assert [bits(r) for r in back[::-1]] == one
    assert len({b["V(out)"] for b in one}) == len(one)


def test_changed_parts_keep_voltage_and_current(rc):
    # at 1 ms the capacitor has 1 - 1/e; then with C = 2u and R = 500 the time constant is 1 ms
    s = fastspice.settle(rc, at=1e-3, tmax=1e-6)
    v0 = s.v("out")
    assert v0 == pytest.approx(1 - math.exp(-1), abs=1e-5)
    r = s.run(1e-3, params={"C1": "2u", "R1": fastspice.scale(0.5)}, tmax=1e-6)
    t, v = r.vectors["time"], r.vectors["V(out)"]
    assert np.max(np.abs(v - (1 - (1 - v0) * np.exp(-t / 1e-3)))) < 1e-5
    # the changes stay in the state at the end
    again = r.state.run(1e-3, tmax=1e-6)
    t, v = again.vectors["time"], again.vectors["V(out)"]
    assert np.max(np.abs(v - (1 - (1 - v0) * np.exp(-(t + 1e-3) / 1e-3)))) < 2e-5


def test_changed_coil_keeps_its_current(buck):
    s = fastspice.settle(buck, at=1e-3)
    r = s.run(20e-6, params={"L1": 47e-6}, tmax=20e-9)
    t, i = r.vectors["time"], r.vectors["I(L1)"]
    # (the first row is V/L times 1 ps off the saved current)
    assert i[0] == pytest.approx(s.i("L1"), abs=1e-6)
    assert abs(np.interp(50e-9, t, i) - i[0]) < 0.02


def test_a_source_with_another_wave(rc):
    # RC low-pass (1 ms), settled at 1 V: a step of 1 V after 1 ms adds 1 - exp(-t / 1 ms)
    s = fastspice.settle(rc, at=20e-3, tmax=1e-4)
    r = s.run(3e-3, sources={"v1": "PULSE(1 2 1m 1n 1n 1)"}, tmax=1e-6)
    t, v = r.vectors["time"], r.vectors["V(out)"]
    want = 1 + np.where(t > 1e-3, 1 - np.exp(-(t - 1e-3) / 1e-3), 0)
    assert np.max(np.abs(v - want)) < 1e-5
    # the wave goes on in a run from the state at the end, as in one run
    half = s.run(1.5e-3, sources={"v1": "PULSE(1 2 1m 1n 1n 1)"}, tmax=1e-6).state
    again = half.run(1.5e-3, tmax=1e-6).vectors["V(out)"]
    assert again[0] == pytest.approx(2 - math.exp(-0.5), abs=1e-5)
    assert again[-1] == pytest.approx(v[-1], abs=1e-5)
    # a number is a constant value; the state itself is as it was
    assert s.run(20e-3, sources={"V1": 3}).vectors["V(out)"][-1] == pytest.approx(3, abs=1e-3)
    assert np.ptp(s.run(1e-3).vectors["V(out)"]) < 1e-6
    for bad, why in (({"V9": 1}, "no source V9"), ({"V1": "1 Rser=5"}, "no value or wave alone"),
                     ({"V1": "1\nR9 a 0 1"}, "no value or wave alone"),
                     ({"V1": "EXP(0 1 1m 1m)"}, "all six values")):
        with pytest.raises(fastspice.FastspiceError, match=why):
            s.run(1e-3, sources=bad)


def test_save_and_load(buck, rc, tmp_path):
    s = fastspice.settle(buck, at=1e-3, params={"R1": 4})
    s.save(tmp_path / "s.fst")
    back = fastspice.load_state(tmp_path / "s.fst", buck, params={"R1": 4})
    assert (back.time, back.period) == (s.time, None)
    step = dict(params={"R1": 2}, sources={"Vin": "SIN(12 1 50k)"})
    assert bits(back.run(1e-4, **step)) == bits(s.run(1e-4, **step))
    with pytest.raises(fastspice.FastspiceError, match="saved state"):
        fastspice.load_state(tmp_path / "s.fst", rc).run(1e-4)
    (tmp_path / "s.fst").write_text(buck.read_text())
    with pytest.raises(fastspice.FastspiceError, match="was not written by"):
        fastspice.load_state(tmp_path / "s.fst", buck)


def batch(cli, tmp_path, name, card):
    """Runs BUCK with another `.tran` card in the program."""
    p = tmp_path / f"{name}.net"
    p.write_text(re.sub(r"(?m)^\.tran .*$", card, BUCK))
    return subprocess.run([str(cli), "-b", str(p)], capture_output=True, text=True)


def test_load_state_reads_a_file_of_the_program(cli, buck, tmp_path):
    o = batch(cli, tmp_path, "a", ".tran 0 1m 0 100n save")
    assert o.returncode == 0, o.stderr
    s, back = fastspice.settle(buck, at=1e-3), fastspice.load_state(tmp_path / "a.fst", buck)
    s.save(tmp_path / "s.fst")
    assert (tmp_path / "s.fst").read_bytes() == (tmp_path / "a.fst").read_bytes()
    assert bits(back.run(1e-4, params={"R1": 2})) == bits(s.run(1e-4, params={"R1": 2}))


def test_the_program_starts_from_a_saved_state(cli, buck, tmp_path):
    s = fastspice.settle(buck, at=1e-3)
    s.save(tmp_path / "s.fst")
    o = batch(cli, tmp_path, "b", ".tran 0 100u 0 100n start=s.fst save")
    assert o.returncode == 0, o.stderr
    s.run(1e-4).state.save(tmp_path / "end.fst")
    assert (tmp_path / "b.fst").read_bytes() == (tmp_path / "end.fst").read_bytes()


def test_a_file_of_another_version_is_refused(cli, buck, tmp_path):
    fastspice.settle(buck, at=1e-4).save(tmp_path / "s.fst")
    t = (tmp_path / "s.fst").read_text()
    assert f"\n.version {fastspice.__version__}\n" in t
    t = t.replace(f".version {fastspice.__version__}\n", ".version 0.9.0\n")
    t = t[: t.rindex(".sum ")]
    h = 0xCBF29CE484222325  # FNV-1a
    for c in t.encode():
        h = (h ^ c) * 0x100000001B3 % 2**64
    (tmp_path / "s.fst").write_text(f"{t}.sum {h:016x}\n")
    why = f"fastspice 0.9.0 wrote it and this is {fastspice.__version__}"
    with pytest.raises(fastspice.FastspiceError, match=re.escape(why)):
        fastspice.load_state(tmp_path / "s.fst", buck)
    o = batch(cli, tmp_path, "c", ".tran 0 100u 0 100n start=s.fst")
    assert o.returncode != 0 and why in o.stderr


def test_minus(rc):
    s = fastspice.settle(rc, at=1e-3, tmax=1e-6)
    d = s.run(1e-3, params={"V1": 2}, tmax=1e-6).minus(s.run(1e-3, tmax=3e-6))
    t, v = d.vectors["time"], d.vectors["V(out)"]
    assert np.all(np.diff(t) > 0)
    assert np.max(np.abs(v - (1 - np.exp(-t / 1e-3)))) < 1e-5
    with pytest.raises(ValueError, match="different times"):
        s.run(1e-4).minus(s.advance(1e-4).run(1e-4))


def test_advance_and_phases(buck):
    s = fastspice.settle(buck)
    p = s.phases(4)
    assert [x.time - s.time for x in p] == pytest.approx([0, 2.5e-6, 5e-6, 7.5e-6], abs=1e-12)
    # one period on, the settled circuit is where it was
    assert s.advance(s.period).i("L1") == pytest.approx(s.i("L1"), abs=5e-3)
    assert len({round(x.i("L1"), 2) for x in p}) > 1
    with pytest.raises(ValueError, match="no clock period"):
        fastspice.settle(buck, at=1e-3).phases(8)
    with pytest.raises(ValueError, match="no clock period"):
        s.run(1e-5, params={"R1": 4}).state.phases(8)


def test_a_deck_that_does_not_settle_says_so(buck):
    with pytest.warns(UserWarning, match="no early stop"):
        fastspice.settle(buck, tstop=100e-6)


def test_refusals_and_failed_runs(buck, tmp_path):
    with pytest.raises(ValueError, match="not both"):
        fastspice.settle(buck, 1e-3, at=1e-3)
    s = fastspice.settle(buck, at=1e-4)
    with pytest.raises(ValueError, match="unknown entries 'param'"):
        s.run_many([dict(param={})], tstop=1e-5)
    with pytest.raises(ValueError, match="length of the run is missing"):
        s.run_many([{}])
    ok, bad = s.run_many([{}, dict(params={"R77": 1})], tstop=1e-5)
    assert ok.ok and not bad.ok and "r77" in bad.message.lower()
    with pytest.raises(fastspice.FastspiceError):
        s.run(1e-5, params={"R77": 1})
    p = tmp_path / "step.net"
    p.write_text(BUCK.replace(".end\n", ".step param Vs list 10 12\n.end\n"))
    with pytest.raises(fastspice.FastspiceError, match=r"\.step"):
        fastspice.settle(p, at=1e-4)


def test_a_hundred_variants_do_not_grow_memory(buck):
    resource = pytest.importorskip("resource")
    unit = 1 if sys.platform == "darwin" else 1024
    s = fastspice.settle(buck, at=1e-4)
    runs = [dict(params={"R1": 1 + k / 10}) for k in range(100)]

    def peak():
        s.run_many(runs, tstop=100e-6, jobs=4, vectors=None)
        return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * unit

    first = peak()
    assert peak() - first < 8e6
