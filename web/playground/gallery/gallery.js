const search = document.querySelector("#search");
if (search) {
  const clean = text => text.toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
  const cards = Array.from(document.querySelectorAll(".card"), card => ({
    card, text: clean(card.textContent + " " + card.dataset.search),
  }));
  const buttons = Array.from(document.querySelectorAll(".filters button"));
  const count = document.querySelector("#count");
  const empty = document.querySelector("#empty");
  let group = "All";

  function filter() {
    const terms = clean(search.value).split(" ").filter(Boolean);
    let matches = 0;
    for (const { card, text } of cards) {
      // "Class D" should not match the D in "Class AB ... discrete".
      const relevant = terms.every(term => term.length <= 2 ? text.split(" ").includes(term) : text.includes(term));
      card.hidden = (group !== "All" && group !== card.dataset.group) || !relevant;
      if (!card.hidden) matches++;
    }
    for (const button of buttons) button.setAttribute("aria-pressed", String(group === button.textContent));
    count.textContent = matches + (matches === 1 ? " circuit" : " circuits");
    empty.hidden = matches > 0;
  }
  function restore() {
    const params = new URLSearchParams(location.search);
    search.value = params.get("q") || "";
    group = buttons.find(button => button.textContent === params.get("category"))?.textContent || "All";
    filter();
  }
  function update() {
    filter();
    const url = new URL(location.href);
    if (group === "All") url.searchParams.delete("category");
    else url.searchParams.set("category", group);
    if (search.value) url.searchParams.set("q", search.value);
    else url.searchParams.delete("q");
    history.replaceState(null, "", url);
  }
  for (const button of buttons) button.addEventListener("click", () => {
    group = button.textContent;
    update();
  });
  document.querySelector("#reset").addEventListener("click", () => {
    group = "All";
    search.value = "";
    update();
    search.focus();
  });
  search.addEventListener("input", update);
  document.addEventListener("keydown", event => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.key === "/" && event.target !== search) {
      event.preventDefault();
      search.focus();
    } else if (event.key === "Escape" && event.target === search) {
      search.value = "";
      update();
    }
  });
  window.addEventListener("pageshow", restore);
  window.addEventListener("popstate", restore);
  document.querySelector(".search").hidden = false;
  document.querySelector(".tools").hidden = false;
  restore();
}

const copy = document.querySelector(".command button");
if (copy) {
  const code = document.querySelector(".command code");
  const icon = copy.firstElementChild;
  let reset;
  copy.hidden = false;
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      copy.textContent = "Copied";
    } catch {
      window.getSelection().selectAllChildren(code);
      copy.textContent = "Selected";
    }
    copy.setAttribute("aria-label", copy.textContent);
    clearTimeout(reset);
    reset = setTimeout(() => {
      copy.replaceChildren(icon);
      copy.setAttribute("aria-label", "Copy command");
    }, 2000);
  });
}
