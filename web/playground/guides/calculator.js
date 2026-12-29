const form = document.getElementById("buck-calc");
const output = form.querySelector("output");
const inputs = [...form.querySelectorAll("input")];
function calculate() {
  const [vin, vout, khz, uh] = inputs.map((i) => i.valueAsNumber);
  if (!form.checkValidity() || vin <= vout) {
    output.textContent = "Use positive values with the input voltage above the output voltage.";
    return;
  }
  const duty = vout / vin;
  const time = (1000 * duty) / khz;
  function show(n) {
    return Number(n.toPrecision(4));
  }
  const results = [
    ["Duty cycle", show(100 * duty) + "%"],
    ["On-time", show(time) + " µs"],
    ["Ripple p-p", show((1000 * (vin - vout) * time) / uh) + " mA"],
  ];
  output.replaceChildren(
    ...results.map(([name, value]) => {
      const span = document.createElement("span"),
        b = document.createElement("b");
      b.textContent = value;
      span.append(name, b);
      return span;
    }),
  );
}
form.addEventListener("input", calculate);
form.addEventListener("submit", (e) => e.preventDefault());
form.addEventListener("reset", () => setTimeout(calculate, 0));
calculate();
