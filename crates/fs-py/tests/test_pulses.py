"""fastspice.pulses / pulse_lib / write_pulse: the CLI's `fastspice pulses` from Python."""
from __future__ import annotations

import pytest

import fastspice


def test_catalogue():
    cat = fastspice.pulses()
    assert cat["format"] == "fastspice-pulses-1"
    names = [p["name"] for p in cat["pulses"]]
    assert "esd-contact" in names and "surge-cwg" in names and "eft-power-5k" in names
    assert any("ISO 7637" in n for n in cat["not_implemented"])


def test_lib_text_and_write(tmp_path):
    text = fastspice.pulse_lib("esd-contact", 2)
    assert ".subckt esd_contact_l2 p n" in text
    paths = fastspice.write_pulse("esd-contact", 2, tmp_path)
    assert paths == [str(tmp_path / "esd_contact_l2.lib")]
    assert (tmp_path / "esd_contact_l2.lib").read_text() == text
    paths = fastspice.write_pulse("surge-cdn-ll", path=tmp_path / "ll")
    assert len(paths) == 3


def test_simulates(tmp_path):
    fastspice.write_pulse("surge-cwg", 1, tmp_path)
    deck = tmp_path / "cwg.net"
    deck.write_text(f"* cwg pytest\n.lib {tmp_path / 'surge_cwg_l1.lib'}\nX1 out 0 surge_cwg_l1\n"
                    "R1 out 0 1e9\n.tran 0 100u 0 50n\n.end\n")
    r = fastspice.run(str(deck), raw_dir=tmp_path, vectors=["V(out)"])
    # level 1 = 0.5 kV open-circuit peak (+-10 %, IEC 61000-4-5 Table 3)
    assert 450 < max(r.vectors["V(out)"]) < 550


def test_telecom_10_700(tmp_path):
    cat = fastspice.pulses()
    tel = next(p for p in cat["pulses"] if p["name"] == "surge-telecom")
    assert "FITTED" in tel["summary"]
    assert [lv["kv"] for lv in tel["levels"]] == [0.5, 1, 2, 4]
    assert not any("10/700" in n for n in cat["not_implemented"])
    fastspice.write_pulse("surge-telecom", 2, tmp_path)
    deck = tmp_path / "tel.net"
    deck.write_text(f"* 10/700 pytest\n.lib {tmp_path / 'surge_telecom_l2.lib'}\n"
                    "X1 a 0 surge_telecom_l2\nR1 a 0 1e9\nX2 b 0 surge_telecom_l2\nR2 b 0 1m\n"
                    ".tran 0 200u 0 0.2u\n.end\n")
    r = fastspice.run(str(deck), raw_dir=tmp_path, vectors=["V(a)", "V(b)"])
    # level 2 = 1 kV open circuit, 25 A short circuit (IEC 61000-4-5 Table A.2, +-10 %)
    assert 900 < max(r.vectors["V(a)"]) < 1100
    assert 22.5 < max(r.vectors["V(b)"]) / 1e-3 < 27.5


def test_errors():
    with pytest.raises(fastspice.PulseError) as e:
        fastspice.pulse_lib("nope", 1)
    assert e.value.exit_code == 2
    with pytest.raises(fastspice.PulseError):
        fastspice.pulse_lib("surge-cdn-ll", 1)
