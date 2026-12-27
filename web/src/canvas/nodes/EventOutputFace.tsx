import { useQuery } from "@tanstack/react-query";
import { Chips, ChoiceChip, NumberChip } from "../../components/face/Chips";
import { Readout, Readouts } from "../../components/face/Readouts";
import { TextChip } from "../../components/face/TextChip";
import {
  ACCOUNT_SPECS,
  accountOf,
  accountOptions,
  accountsOf,
  NO_ACCOUNT,
} from "../../lib/accounts";
import { aboutQuery, accountsQuery } from "../../lib/api";
import { useFeeds } from "../../lib/resolved";
import type {
  Account,
  EventOutputTarget,
  FeedEntry,
  PatchNode,
  PatchNodeOf,
} from "../../lib/types";
import { useWorkspaceNow, useWorkspaceSelect } from "../context";
import { patchNode } from "../graph";
import { Inspect, InspectSection } from "../inspector";
import {
  feedTarget,
  fittingFeeds,
  newOutputTarget,
  outputServices,
  placeOf,
  type SigningTarget,
  serviceLabel,
  signsIn,
  takesMessage,
  WEBHOOK_FORMATS,
} from "./eventOutput";
import { FeedOutputControls } from "./FeedOutputControls";
import { MessageChip } from "./MessageChip";
import { FaceBody, NodeShell } from "./NodeShell";
import { OutputDelivery } from "./OutputDelivery";

const NO_ACCOUNTS: readonly Account[] = [];
const NO_FEEDS: readonly FeedEntry[] = [];

export function EventOutputFace({ node }: { node: PatchNode }) {
  if (node.kind !== "event_output") {
    return null;
  }
  return <EventOutputNodeFace node={node} />;
}

function EventOutputNodeFace({ node }: { node: PatchNodeOf<"event_output"> }) {
  const now = useWorkspaceNow();
  const notify = useQuery(aboutQuery(true)).data?.notify === true;
  const accounts = useQuery(accountsQuery()).data ?? NO_ACCOUNTS;
  const target = node.data.target;
  const offered = useWorkspaceSelect((workspace) => workspace.context.catalog.feeds) ?? NO_FEEDS;
  const sources = useFeeds(node.id, "events");
  const feeds = fittingFeeds(offered, sources);
  const inputs = sources.length;
  const editOutput = (next: Partial<PatchNodeOf<"event_output">["data"]>) => {
    now().edit((snapshot) => ({
      ...snapshot,
      graph: patchNode(snapshot.graph, node.id, (current) =>
        current.kind === "event_output"
          ? { ...current, data: { ...current.data, ...next } }
          : current,
      ),
    }));
  };
  const editTarget = (next: EventOutputTarget) => editOutput({ target: next });
  return (
    <NodeShell node={node} title="Event output" category="output">
      <Inspect node={node.id}>
        <InspectSection>
          <Chips inset="none">
            <ChoiceChip
              label="Service"
              title="Output service"
              value={target.service}
              options={outputServices(notify, target.service, feeds)}
              onChange={(service) => editTarget(newOutputTarget(service, feeds))}
            />
            <TargetChips target={target} feeds={feeds} accounts={accounts} onEdit={editTarget} />
            {takesMessage(target.service) && (
              <MessageChip
                value={node.data.message ?? ""}
                onCommit={(message) => editOutput({ message })}
              />
            )}
          </Chips>
        </InspectSection>
      </Inspect>
      <FaceBody>
        <Readouts columns={2}>
          <Readout label="Service" title="Where events go">
            {serviceLabel(target.service, feeds)}
          </Readout>
          <Readout label="Feeds" title="Wired event sources">
            {inputs}
          </Readout>
          <TargetReadout target={target} accounts={accounts} />
        </Readouts>
        {target.service === "feed" ? (
          <FeedOutputControls
            node={node.id}
            target={target}
            connected={inputs > 0}
            onEdit={editTarget}
          />
        ) : (
          <OutputDelivery node={node.id} />
        )}
      </FaceBody>
    </NodeShell>
  );
}

function TargetReadout({
  target,
  accounts,
}: {
  target: EventOutputTarget;
  accounts: readonly Account[];
}) {
  if (target.service === "csv" || target.service === "text") {
    return (
      <Readout label="File" wide>
        {target.file.trim() || null}
      </Readout>
    );
  }
  if (target.service === "tunnel") {
    return (
      <Readout label="Interface" wide>
        {target.interface.trim() || null}
      </Readout>
    );
  }
  if (signsIn(target)) {
    const account = accountOf(accountsOf(accounts, [target.service]), target.account ?? NO_ACCOUNT);
    const place = placeOf(target);
    return (
      <>
        <Readout label="Account" wide={place === undefined}>
          {account?.name ?? null}
        </Readout>
        {place !== undefined && <Readout label={place.label}>{place.value.trim() || null}</Readout>}
      </>
    );
  }
  return null;
}

type TargetOf<S extends EventOutputTarget["service"]> = Extract<EventOutputTarget, { service: S }>;

function TargetChips({
  target,
  feeds,
  accounts,
  onEdit,
}: {
  target: EventOutputTarget;
  feeds: readonly FeedEntry[];
  accounts: readonly Account[];
  onEdit: (next: EventOutputTarget) => void;
}) {
  switch (target.service) {
    case "recordings":
    case "desktop":
      return null;
    case "csv":
    case "text":
      return (
        <TextChip
          label="File"
          name={target.service === "csv" ? "CSV file name" : "Text file name"}
          title="Appended in Recordings/events. Letters, digits, - _ and ."
          value={target.file}
          onCommit={(file) => onEdit({ ...target, file })}
        />
      );
    case "feed":
      return <FeedChips target={target} feeds={feeds} onEdit={onEdit} />;
    case "tunnel":
      return <TunnelChips target={target} onEdit={onEdit} />;
    case "webhook":
    case "matrix":
    case "postgres":
    case "influx":
    case "mqtt":
      return <AccountChips target={target} accounts={accounts} onEdit={onEdit} />;
  }
}

function TunnelChips({
  target,
  onEdit,
}: {
  target: TargetOf<"tunnel">;
  onEdit: (next: EventOutputTarget) => void;
}) {
  return (
    <>
      <TextChip
        label="Interface"
        name="Network interface name"
        title="TUN interface name; macOS uses utun followed by a number. Creating an interface requires system networking privileges."
        value={target.interface}
        onCommit={(name) => onEdit({ ...target, interface: name })}
      />
      <TextChip
        label="IPv4"
        name="Interface IPv4 address"
        title="Local IPv4 address of the interface"
        value={target.address}
        onCommit={(address) => onEdit({ ...target, address })}
      />
      <NumberChip
        label="Prefix"
        title="Interface IPv4 prefix length"
        value={target.prefix}
        shown={`/${target.prefix}`}
        min={0}
        max={32}
        step={1}
        onCommit={(prefix) => onEdit({ ...target, prefix })}
      />
    </>
  );
}

/** The account an output signs in with, from the Library, and where inside it the output sends. */
function AccountChips({
  target,
  accounts,
  onEdit,
}: {
  target: SigningTarget;
  accounts: readonly Account[];
  onEdit: (next: EventOutputTarget) => void;
}) {
  const own = accountsOf(accounts, [target.service]);
  const account = accountOf(own, target.account ?? NO_ACCOUNT);
  const place = placeOf(target);
  return (
    <>
      <ChoiceChip
        label="Account"
        title={`${ACCOUNT_SPECS[target.service].label} account, from the Accounts list`}
        value={target.account ?? NO_ACCOUNT}
        options={accountOptions(own, target.account ?? NO_ACCOUNT)}
        quiet={account === undefined}
        onChange={(id) => onEdit({ ...target, account: id })}
      />
      {place !== undefined && (
        <TextChip
          label={place.label}
          title={place.title}
          value={place.value}
          onCommit={(value) => onEdit(place.set(value))}
        />
      )}
      {target.service === "webhook" && (
        <ChoiceChip
          label="Format"
          title="Webhook payload format"
          value={target.format ?? "json"}
          options={WEBHOOK_FORMATS}
          onChange={(format) => onEdit({ ...target, format })}
        />
      )}
    </>
  );
}

function FeedChips({
  target,
  feeds,
  onEdit,
}: {
  target: TargetOf<"feed">;
  feeds: readonly FeedEntry[];
  onEdit: (next: TargetOf<"feed">) => void;
}) {
  const format = target.format ?? "";
  const options = feeds.map((feed) => ({ value: feed.format, label: feed.name }));
  if (!options.some((option) => option.value === format)) {
    options.push({ value: format, label: format === "" ? "none" : format });
  }
  return (
    <>
      <ChoiceChip
        label="Format"
        title="Feed format"
        value={format}
        options={options}
        onChange={(next) => onEdit(feedTarget(feeds.find((feed) => feed.format === next)))}
      />
      <TextChip
        label="Listen"
        name="Feed listen address"
        title="TCP server address. Wire events in, then connect a client here."
        value={target.address}
        onCommit={(address) => onEdit({ ...target, address, enabled: false })}
      />
    </>
  );
}
