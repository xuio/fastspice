"""Files that a deck names: `.step ... file=`, `wavefile=`, `.savebias`, `.wave`."""

import wave

import fastspice as fs


def run(tmp_path, cards):
    deck = tmp_path / "t.net"
    deck.write_text(f"* t\n{cards}\n.end\n")
    return fs.run(deck, log=True)


def test_step_values_from_a_file(tmp_path):
    (tmp_path / "v.txt").write_text("1k ; first\n3k, 4k\n")
    r = run(tmp_path, "V1 a 0 1\nR1 a b 1k\nR2 b 0 {r}\n.param r=1\n.step param r file=v.txt\n"
            ".tran 1m\n.meas tran vb FIND V(b) AT 1m")
    assert [round(float(s.meas["vb"]), 6) for s in r.steps] == [0.5, 0.75, 0.8]


def test_a_sound_file_as_source(tmp_path):
    with wave.open(str(tmp_path / "s.wav"), "wb") as w:
        w.setparams((1, 2, 1000, 0, "NONE", ""))
        w.writeframes(b"".join(v.to_bytes(2, "little", signed=True) for v in (0, 16384, -8192)))
    r = run(tmp_path, "V1 a 0 wavefile=s.wav\nR1 a 0 1k\n.tran 4m\n.meas hi MAX V(a)\n"
            ".meas lo MIN V(a)\n.savebias b.nds\n.wave o.wav 16 8k V(a)")
    assert (r.steps[0].meas["hi"], r.steps[0].meas["lo"]) == (0.5, -0.25)
    # output files are for the command line; that is said
    assert not (tmp_path / "b.nds").exists() and not (tmp_path / "o.wav").exists()
    said = "write their files in runs of the command line only"
    assert said in r.log and ["files"] == [n["kind"] for n in r.notices if said in n["message"]]
