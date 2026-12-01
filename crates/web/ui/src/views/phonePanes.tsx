// The phone's bodies for the overlord and session views: a live pane over
// the bridge (remotePane.ts) with the input dock, the read-only transcript,
// and a session's details, in tabs. Only app.tsx imports this.

import type { ComponentChildren } from "preact";
import { useMemo, useState } from "preact/hooks";
import { isRunning } from "../actions";
import { ResumeButton, type Runner, RunnerNote } from "../components/Actions";
import { Pane, type PhoneExtras } from "../components/Pane";
import type { MakeLink } from "../paneLink";
import type { Overlord, SessionBase } from "../proto";
import type { RemoteTransport } from "../remote";
import { RemotePaneLink } from "../remotePane";
import type { Store } from "../store";
import { StartOverlord } from "./Overlord";
import { Empty } from "./Phone";
import { SessionText } from "./Transcript";

/** The Transcript tab with no messages: "No messages yet", else the words it has (loading, an error). */
function transcriptEmpty(text: string): ComponentChildren {
  if (text === "No messages yet.") return <Empty title="No messages yet" />;
  return <p class="empty-note">{text}</p>;
}

/** A bridge stream for `target`. */
function useStream(t: RemoteTransport, target: string): MakeLink {
  return useMemo<MakeLink>(
    () => (screen, onState) => new RemotePaneLink({ bridge: t, target, screen, onState }),
    [t, target],
  );
}

export type Tab = "terminal" | "transcript" | "details";

const LABELS: Record<Tab, string> = {
  terminal: "Terminal",
  transcript: "Transcript",
  details: "Details",
};

/** The tabs a session shows: the terminal first while it runs. */
export function sessionTabs(running: boolean): Tab[] {
  return running ? ["terminal", "transcript", "details"] : ["transcript", "details"];
}

function Tabs({ tabs, on, pick }: { tabs: Tab[]; on: Tab; pick: (t: Tab) => void }) {
  return (
    <div class="tabs view-tabs" role="tablist">
      {tabs.map((t) => (
        <button
          type="button"
          role="tab"
          aria-selected={t === on}
          class={t === on ? "on" : ""}
          onClick={() => pick(t)}
        >
          {LABELS[t]}
        </button>
      ))}
    </div>
  );
}

/** The tab shown: the one picked if it is offered, else the first. */
function useTab(tabs: Tab[]): [Tab, (t: Tab) => void] {
  const [picked, pick] = useState<Tab | null>(null);
  const first = tabs[0] ?? "transcript";
  return [picked && tabs.includes(picked) ? picked : first, pick];
}

const OVERLORD_TABS: Tab[] = ["terminal", "transcript", "details"];

/** The overlord: its terminal (Start when it isn't running), its transcript, its agents and buttons. */
export function OverlordBody({
  store,
  t,
  o,
  details,
  extras,
}: {
  store: Store;
  t: RemoteTransport;
  o: Overlord;
  details: ComponentChildren;
  extras: PhoneExtras;
}) {
  const makeLink = useStream(t, "overlord");
  const [tab, pick] = useTab(OVERLORD_TABS);
  return (
    <>
      <Tabs tabs={OVERLORD_TABS} on={tab} pick={pick} />
      {tab === "terminal" ? (
        <Pane
          store={store}
          makeLink={makeLink}
          watch={`${o.id}:${o.status}`}
          expectId={o.id}
          phone={extras}
          notRunning={
            <Empty title="The overlord isn't running" action={<StartOverlord store={store} />} />
          }
        />
      ) : tab === "transcript" ? (
        <SessionText store={store} api={t} s={o} emptyView={transcriptEmpty} />
      ) : (
        details
      )}
    </>
  );
}

/** A session: Terminal (while it runs), Transcript, Details. */
export function SessionBody({
  store,
  t,
  s,
  act,
  details,
  extras,
}: {
  store: Store;
  t: RemoteTransport;
  s: SessionBase;
  act: Runner;
  details: ComponentChildren;
  extras: PhoneExtras;
}) {
  const running = isRunning(s);
  const tabs = sessionTabs(running);
  const [tab, pick] = useTab(tabs);
  return (
    <>
      <Tabs tabs={tabs} on={tab} pick={pick} />
      {tab === "terminal" ? (
        <SessionTerm store={store} t={t} s={s} act={act} extras={extras} />
      ) : tab === "transcript" ? (
        <SessionText store={store} api={t} s={s} act={act} emptyView={transcriptEmpty} />
      ) : (
        details
      )}
    </>
  );
}

function SessionTerm({
  store,
  t,
  s,
  act,
  extras,
}: {
  store: Store;
  t: RemoteTransport;
  s: SessionBase;
  act: Runner;
  extras: PhoneExtras;
}) {
  const makeLink = useStream(t, s.id);
  return (
    <Pane
      key={s.id}
      store={store}
      makeLink={makeLink}
      watch={`${s.status}:${s.tmux_session ?? ""}`}
      phone={extras}
      notRunning={
        <Empty
          title="This session isn't running"
          action={
            <>
              <ResumeButton s={s} r={act} />
              <RunnerNote r={act} />
            </>
          }
        />
      }
    />
  );
}
