import { Button } from "../../components/BaseControls";
import { BTN } from "../../components/controls";
import { SettingRow } from "../../components/Settings";
import { revealDeviceNames } from "../../lib/audio/devices";
import type { ListedDevices } from "./useAudioDevices";

/** Offers to name the audio devices while the browser hides their names. */
export function DeviceNamesRow({ listed, refresh }: ListedDevices) {
  if (listed === null || listed.named) {
    return null;
  }
  return (
    <SettingRow label="Names">
      <Button
        type="button"
        className={BTN}
        title="The browser names devices once the page may use the microphone"
        onClick={() => {
          revealDeviceNames()
            .then(refresh)
            .catch((err: unknown) => console.error("naming audio devices failed:", err));
        }}
      >
        Show
      </Button>
    </SettingRow>
  );
}
