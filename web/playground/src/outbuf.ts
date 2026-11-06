// Batched appends to the Output panel. `el.textContent += chunk` per engine
// stdout chunk re-serialises the whole panel each time (O(n^2) for chatty decks); this
// collects the chunks and appends them as one text node per animation frame.

export class OutputBuffer {
  private pending: string[] = [];
  private scheduled = false;

  private readonly el: { append(text: string): void };
  private readonly schedule: (f: () => void) => void;

  constructor(el: { append(text: string): void }, schedule: (f: () => void) => void = (f) => requestAnimationFrame(() => f())) {
    this.el = el;
    this.schedule = schedule;
  }

  /** Queues `text`; it reaches the panel at the next frame (or flush()). */
  push(text: string): void {
    if (text === "") return;
    this.pending.push(text);
    if (this.scheduled) return;
    this.scheduled = true;
    this.schedule(() => {
      this.scheduled = false;
      this.flush();
    });
  }

  /** Appends everything queued now (before writing directly to the panel). */
  flush(): void {
    if (this.pending.length === 0) return;
    const text = this.pending.join("");
    this.pending = [];
    this.el.append(text);
  }

  /** Drops what is queued (the panel is about to be replaced as a whole). */
  discard(): void {
    this.pending = [];
  }
}
