"""fastspice.analyze("stft", ...): the short-time FFT grid of `fastspice analyze stft`."""
from __future__ import annotations

import struct

import pytest

import fastspice

# 1 V / 2 kHz sine for 10 ms
DECK = """* analyze stft pytest: 2 kHz sine
V1 out 0 SIN(0 1 2k)
R1 out 0 1k
.tran 0 10m 0 2u
.end
"""


@pytest.fixture(scope="module")
def raw(tmp_path_factory):
    d = tmp_path_factory.mktemp("stft")
    deck = d / "sine.net"
    deck.write_text(DECK)
    r = fastspice.run(str(deck), raw_dir=d)
    assert r.raw_path is not None
    return r


def test_stft_peaks_follow_the_tone(raw):
    rep = fastspice.analyze("stft", raw, ["V(out)"], frame=2e-3, overlap=0.5, fmax=10e3)
    assert rep["kind"] == "stft"
    df = rep["options"]["df"]
    run = rep["runs"][0]
    assert run["frames"] == 9 and len(run["t"]) == 9
    s = run["signals"][0]
    assert len(s["db"]) == 9 and len(s["db"][0]) == rep["options"]["bins"]
    for f, d in zip(s["peak_f"], s["peak_db"]):
        assert abs(f - 2e3) <= df
        # 0 dBV peak, Hann scalloping at most 1.43 dB
        assert -1.5 <= d <= 0.05


def test_stft_bin_and_size_guard(raw, tmp_path):
    b = tmp_path / "grid.bin"
    rep = fastspice.analyze("stft", raw, ["V(out)"], frame=2e-3, bin=str(b))
    s = rep["runs"][0]["signals"][0]
    assert s["db"] is None and s["offset"] == 0
    data = b.read_bytes()
    assert len(data) == 4 * rep["options"]["cells"]
    first = struct.unpack_from("<f", data, 0)[0]
    inline = fastspice.analyze("stft", raw, ["V(out)"], frame=2e-3)["runs"][0]["signals"][0]
    assert first == pytest.approx(inline["db"][0][0], rel=1e-6)
    with pytest.raises(fastspice.AnalysisError) as e:
        fastspice.analyze("stft", raw, ["V(out)"], frame=2e-3, hop=1e-6, max_cells=1000)
    assert e.value.exit_code == 2
    rep = fastspice.analyze("stft", raw, ["V(out)"], frame=2e-3, hop=1e-6, max_cells=1000,
                            decimate=True)
    assert rep["options"]["cells"] <= 1000 and rep["options"]["decimation"] > 1
    assert rep["summary"]["notices"]


def test_stft_frame_longer_than_run_is_null(raw):
    rep = fastspice.analyze("stft", raw, ["V(out)"], frame=20e-3)
    run = rep["runs"][0]
    assert run["status"] == "failed" and run["frames"] is None
    assert any("longer than the window" in n for n in run["notices"])
