import { describe, expect, it } from "vitest";
import { rows, VOICES } from "./voices";

describe("voices", () => {
  it("link to their source over HTTPS", () => {
    for (const voice of VOICES) {
      expect(voice.href, voice.who).toMatch(/^https:\/\//);
    }
  });

  it("quote nobody twice", () => {
    const quotes = VOICES.map((voice) => voice.quote);
    expect(new Set(quotes).size).toBe(quotes.length);
  });
});

describe("rows", () => {
  it("splits every voice over two rows, the first never shorter", () => {
    const [first = [], second = []] = rows(VOICES);
    expect([...first, ...second]).toEqual(VOICES);
    expect(first.length - second.length).toBeGreaterThanOrEqual(0);
    expect(first.length - second.length).toBeLessThanOrEqual(1);
  });
});
