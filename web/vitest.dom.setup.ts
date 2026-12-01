import { afterEach } from "vitest";
import { cleanup } from "./src/test/dom";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

afterEach(cleanup);
