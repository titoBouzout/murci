import type { Harbor, Window } from "./types";

const HOURS = 24;

/** Draws the day of a harbor, with a bar for each window a boat can leave in. */
export function draw(canvas: HTMLCanvasElement, harbor: Harbor, windows: Window[]) {
  const pen = canvas.getContext("2d");
  if (!pen) return;

  const at = (time: string) => {
    const [hours, minutes] = time.split(":").map(Number);
    return ((hours + minutes / 60) / HOURS) * canvas.width;
  };

  pen.clearRect(0, 0, canvas.width, canvas.height);
  pen.fillText(`${harbor.name}, ${harbor.depth} m`, 8, 16);
  for (const { opens, closes, highest } of windows) {
    pen.fillStyle = highest > 1.2 ? "#5460e6" : "#8d97ff";
    pen.fillRect(at(opens), 32, at(closes) - at(opens), canvas.height - 48);
  }
}
