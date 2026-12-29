import { describe, expect, it } from "vitest";
import { Ports } from "./ports";

function port(usbVendorId: number, usbProductId = 1) {
  return { connected: true, getInfo: () => ({ usbVendorId, usbProductId }) } as SerialPort & {
    connected: boolean;
  };
}

function browser(...granted: SerialPort[]) {
  const serial = {
    granted,
    pick: undefined as SerialPort | undefined,
    getPorts: async () => serial.granted,
    requestPort: async () => {
      if (serial.pick === undefined) {
        throw new DOMException("none picked", "NotFoundError");
      }
      serial.granted.push(serial.pick);
      return serial.pick;
    },
  };
  return { serial, ports: new Ports(serial as unknown as Serial) };
}

describe("serial ports", () => {
  it("lists the ports granted earlier and the one just picked", async () => {
    const { serial, ports } = browser(port(1));
    expect(await ports.pick()).toBeNull();
    expect(await ports.list()).toEqual([{ port: "1", vid: 1, pid: 1 }]);
    serial.pick = port(2);
    expect(await ports.pick()).toBe("2");
    expect(await ports.list()).toHaveLength(2);
  });

  it("finds a radio that restarted as another port under its old name", async () => {
    const [radio, back] = [port(1), port(1)];
    const { serial, ports } = browser(radio, port(2));
    await ports.list();
    radio.connected = false;
    await expect(ports.get("1")).rejects.toThrow("not connected");
    expect(await ports.list()).toHaveLength(1);
    serial.granted.push(back);
    expect(await ports.get("1")).toBe(back);
  });

  it("keeps two radios of one kind apart", async () => {
    const [left, right] = [port(1), port(1)];
    const { ports } = browser(left, right);
    await ports.list();
    expect(await ports.get("1")).toBe(left);
    expect(await ports.get("2")).toBe(right);
  });
});
