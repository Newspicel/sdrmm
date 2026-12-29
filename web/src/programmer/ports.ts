/** The ports this page may use, under names that outlive a radio that restarts. */
export class Ports {
  readonly #serial: Serial;
  readonly #named = new Map<string, SerialPort>();
  #next = 1;

  constructor(serial: Serial) {
    this.#serial = serial;
  }

  async list(): Promise<{ port: string; vid?: number; pid?: number }[]> {
    await this.#follow();
    const present = new Set(await this.#serial.getPorts());
    return [...this.#named]
      .filter(([, port]) => present.has(port) && isConnected(port))
      .map(([name, port]) => {
        const { usbVendorId, usbProductId } = port.getInfo();
        return { port: name, vid: usbVendorId, pid: usbProductId };
      });
  }

  /** Asks the operator for one more port; null when they pick none. */
  async pick(): Promise<string | null> {
    try {
      const port = await this.#serial.requestPort();
      return this.#name(port);
    } catch (error) {
      if (error instanceof DOMException && error.name === "NotFoundError") {
        return null;
      }
      throw error;
    }
  }

  async get(name: string): Promise<SerialPort> {
    await this.#follow();
    const port = this.#named.get(name);
    if (port === undefined || !isConnected(port)) {
      throw new Error("the radio is not connected");
    }
    return port;
  }

  /** A radio that restarted can come back as another port object; it takes its old name. */
  async #follow(): Promise<void> {
    const known = new Set(this.#named.values());
    for (const port of await this.#serial.getPorts()) {
      if (known.has(port) || !isConnected(port)) {
        continue;
      }
      const old = [...this.#named].find(
        ([, other]) => !isConnected(other) && sameKind(other, port),
      );
      if (old === undefined) {
        this.#name(port);
      } else {
        this.#named.set(old[0], port);
      }
    }
  }

  #name(port: SerialPort): string {
    const known = [...this.#named].find(([, other]) => other === port);
    if (known !== undefined) {
      return known[0];
    }
    const name = String(this.#next);
    this.#next += 1;
    this.#named.set(name, port);
    return name;
  }
}

/** Browsers without the attribute only list ports that are there. */
function isConnected(port: SerialPort): boolean {
  return port.connected ?? true;
}

function sameKind(left: SerialPort, right: SerialPort): boolean {
  const [a, b] = [left.getInfo(), right.getInfo()];
  return a.usbVendorId === b.usbVendorId && a.usbProductId === b.usbProductId;
}
