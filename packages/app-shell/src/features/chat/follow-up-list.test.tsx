import { createChatStore } from "@ora/chat";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";
import { ChatStoreContext } from "../../chat-store-context";
import { AppI18nProvider } from "../../i18n/i18n";
import { appI18n } from "../../i18n/i18n-instance";
import { createTestClient } from "../../test/contracts-transport";
import { FollowUpList } from "./follow-up-list";

afterEach(cleanup);

function showQueue(data: string) {
  const store = createChatStore(createTestClient({}).session, {
    followUpStorage: {
      read: () => data,
      write: (next) => {
        data = next;
      },
    },
  });
  render(
    <AppI18nProvider>
      <ChatStoreContext.Provider value={store}>
        <FollowUpList
          target={{ identity: "original", ready: () => true }}
          sessionId="s"
          blocked={false}
        />
      </ChatStoreContext.Provider>
    </AppI18nProvider>,
  );
  return () => data;
}

it("requires removing the unreadable slot before allowing manual resume", async () => {
  const user = userEvent.setup();
  const read = showQueue(
    JSON.stringify({
      s: { identity: "original", items: [null, { id: "b", text: "B" }] },
    }),
  );
  expect(screen.getByRole("alert")).toHaveTextContent(
    appI18n.t("chat.queueDamaged"),
  );
  const resume = screen.getByRole("button", {
    name: appI18n.t("chat.queueResume"),
  });
  expect(resume).toBeDisabled();
  const slot = within(screen.getAllByRole("listitem")[0]!);
  expect(
    slot.getByRole("button", { name: appI18n.t("chat.queueEdit") }),
  ).toBeDisabled();
  await user.click(
    slot.getByRole("button", { name: appI18n.t("chat.queueRemove") }),
  );
  expect(screen.queryByRole("alert")).toBeNull();
  expect(resume).toBeEnabled();
  expect(JSON.parse(read()).s).toMatchObject({
    paused: true,
    items: [{ id: "b", text: "B" }],
  });
});

it("explains why an unreadable local journal cannot be replaced", () => {
  const read = showQueue("{");
  expect(screen.getByRole("alert")).toHaveTextContent(
    appI18n.t("chat.queueUnreadable"),
  );
  expect(read()).toBe("{");
});
