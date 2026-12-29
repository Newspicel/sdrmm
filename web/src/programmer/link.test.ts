import { describe, expect, it } from "vitest";
import { LINK_BYTES, LinkFeed, LinkTap } from "./link";

function link() {
  const memory = new SharedArrayBuffer(LINK_BYTES);
  return { feed: new LinkFeed(memory), tap: new LinkTap(memory) };
}

const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes);

describe("serial link", () => {
  it("hands bytes over in order, across the end of the ring", () => {
    const { feed, tap } = link();
    const chunk = Uint8Array.from({ length: 50_000 }, (_, index) => index % 251);
    for (let round = 0; round < 3; round += 1) {
      const got = new Uint8Array(chunk.length);
      feed.push(chunk);
      expect(tap.receive(got, 0)).toBe(chunk.length);
      expect(got).toEqual(chunk);
    }
  });

  it("says how far it got when the radio falls silent", () => {
    const { feed, tap } = link();
    feed.push(Uint8Array.of(1, 2));
    expect(tap.receive(new Uint8Array(3), 5)).toBe(2);
  });

  it("forgets what came before a discard", () => {
    const { feed, tap } = link();
    const got = new Uint8Array(1);
    feed.push(Uint8Array.of(1, 2));
    tap.discard();
    feed.push(Uint8Array.of(3));
    tap.receive(got, 0);
    expect(got[0]).toBe(3);
  });

  it("tells a radio that left from a silent one, until the port opens again", () => {
    const { feed, tap } = link();
    feed.gone();
    expect(tap.receive(new Uint8Array(1), 5)).toBeNull();
    expect(text(tap.trouble())).toBe("the radio left its port");
    feed.opened();
    expect(tap.receive(new Uint8Array(1), 0)).toBe(0);
  });

  it("carries why the page could not do what was asked", () => {
    const { feed, tap } = link();
    expect(tap.ask(() => feed.settle("a long reason"))).toBe(false);
    expect(tap.ask(() => feed.settle("short"))).toBe(false);
    expect(text(tap.trouble())).toBe("short");
    expect(tap.ask(() => feed.settle())).toBe(true);
  });

  it("carries a cancel", () => {
    const { feed, tap } = link();
    expect(tap.cancelled()).toBe(false);
    feed.cancel();
    expect(tap.cancelled()).toBe(true);
  });
});
