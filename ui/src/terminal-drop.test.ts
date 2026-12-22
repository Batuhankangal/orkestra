import { describe, expect, it } from "vitest";
import { addDropTarget, deliverDrop, dropText, quotePath } from "./terminal-drop";

describe("drop path quoting", () => {
  it("quotes only paths that need it", () => {
    expect(quotePath("C:\\Users\\kullanici\\resim.png")).toBe("C:\\Users\\kullanici\\resim.png");
    expect(quotePath("C:\\Users\\kullanici\\Ekran görüntüsü 1.png")).toBe('"C:\\Users\\kullanici\\Ekran görüntüsü 1.png"');
    expect(quotePath("C:\\a&b\\x.txt")).toBe('"C:\\a&b\\x.txt"');
    expect(dropText(["C:\\a.txt", "C:\\b c.txt", ""])).toBe('C:\\a.txt "C:\\b c.txt"');
  });
});

describe("desktop drop delivery", () => {
  const over = (got: unknown[][], left: number) => (paths: string[], x: number, y: number) => {
    if (!Number.isNaN(x) && x < left) return false;
    got.push([paths, x, y]);
    return true;
  };

  it("scales physical pixels and gives the paths to the terminal under the point", () => {
    const a: unknown[][] = [];
    const b: unknown[][] = [];
    const removeA = addDropTarget(over(a, 100));
    const removeB = addDropTarget(over(b, 1000));
    expect(deliverDrop(["C:\\a.png", 5], 300, 50, 2)).toBe(true);
    expect(a).toEqual([[["C:\\a.png"], 150, 25]]);
    expect(b).toEqual([]);
    // Two terminals and none under the point: nothing is typed.
    expect(deliverDrop(["C:\\a.png"], 100, 50, 2)).toBe(false);
    expect(deliverDrop("C:\\a.png", 300, 50, 1)).toBe(false);
    removeA();
    removeB();
    expect(deliverDrop(["C:\\a.png"], 300, 50, 1)).toBe(false);
  });

  it("a single mounted terminal takes a drop that missed it", () => {
    const got: unknown[][] = [];
    const remove = addDropTarget(over(got, 100));
    expect(deliverDrop(["C:\\b.png"], 10, 10, 1)).toBe(true);
    expect(got.length).toBe(1);
    expect(got[0][0]).toEqual(["C:\\b.png"]);
    expect(Number.isNaN(got[0][1])).toBe(true);
    remove();
  });
});
