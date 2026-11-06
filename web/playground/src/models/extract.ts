// Pure helpers of the model library: pull a .model card out of a deck, place a card in a deck.

/** The `.model <name> ...` card of a deck, with its `+` continuation lines; null if absent. */
export function extractModel(deck: string, name: string): string | null {
  const lines = deck.split(/\r?\n/);
  const head = new RegExp(`^\\s*\\.model\\s+${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(\\s|\\(|$)`, "i");
  const i = lines.findIndex((l) => head.test(l));
  if (i < 0) return null;
  const card = [lines[i].trim()];
  for (let j = i + 1; j < lines.length && /^\s*\+/.test(lines[j]); j++) card.push(lines[j].trim());
  return card.join("\n");
}

/** The model type of a card (`D`, `NPN`, `NMOS`, `SW`, ...), upper case. */
export function modelType(card: string): string {
  const m = /^\s*\.model\s+\S+\s+([A-Za-z]+)/i.exec(card);
  return m ? m[1].toUpperCase() : "?";
}

/**
 * Where to insert a card: before the first `.end` line (or at the end of the deck), on lines of
 * its own. Returns the offset and the text to insert (with the needed line breaks).
 */
export function insertionPoint(deck: string, card: string): { at: number; text: string } {
  const m = /^[ \t]*\.end[ \t]*(?:[;*$].*)?$/im.exec(deck);
  if (m) return { at: m.index, text: `${card}\n` };
  const sep = deck === "" || deck.endsWith("\n") ? "" : "\n";
  return { at: deck.length, text: `${sep}${card}\n` };
}
