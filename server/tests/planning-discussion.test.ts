import { describe, expect, it } from "vitest";
import { createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

describe("Planning, participants & discussions", () => {
  it("validates invitees, creates operation + unique invitations atomically, and enforces organizer edits", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    // Reject unknown invitee or self-invite
    expect(
      (
        await h.request("POST", "/v1/operations", {
          token: TOKEN_ADA,
          body: {
            id: "op_bad1",
            invitees: [ada.id],
            data: { title: "Op", location: "Stanton", description: "", start_time: "2026-12-20T20:00:00Z" },
          },
        })
      ).status
    ).toBe(422);

    const create = await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_raid-1",
        invitees: [lin.id, lin.id, sol.id],
        data: {
          title: "Raid Xenothreat",
          location: "Pyro",
          description: "Rendez-vous 20h",
          start_time: "2026-12-20T20:00:00Z",
        },
      },
    });
    expect(create.status).toBe(201);
    expect(create.json.created_by).toBe(ada.id);

    // Retry is idempotent
    const retry = await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_raid-1",
        invitees: [],
        data: { title: "Autre", location: "", description: "", start_time: "2026-12-20T20:00:00Z" },
      },
    });
    expect(retry.status).toBe(200);
    expect(retry.json.title).toBe("Raid Xenothreat");

    const parts = (await h.request("GET", "/v1/participants", { token: TOKEN_ADA })).json;
    expect(parts).toHaveLength(2);
    expect(parts.every((p: any) => p.status === "registered")).toBe(true);

    // Only organizer can edit details
    expect(
      (
        await h.request("PATCH", "/v1/operations/op_raid-1", {
          token: TOKEN_LIN,
          body: { title: "Hack" },
        })
      ).status
    ).toBe(403);

    const edited = await h.request("PATCH", "/v1/operations/op_raid-1", {
      token: TOKEN_ADA,
      body: { title: "Raid Xenothreat v2", status: "ongoing" },
    });
    expect(edited.status).toBe(200);
    expect(edited.json.title).toBe("Raid Xenothreat v2");
    expect(edited.json.status).toBe("ongoing");
  });

  it("enforces participation CAS, organizer invite withdrawal, and preserves legacy role", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_cas",
        invitees: [lin.id, sol.id],
        data: { title: "Minage", location: "Lyria", description: "", start_time: "2026-12-21T20:00:00Z" },
      },
    });

    // Assign legacy role to Lin directly in DB
    h.runner.exec(
      "UPDATE participants SET role = 'Pilote' WHERE operation_id = 'op_cas' AND member_id = ?",
      lin.id
    );

    // Lin confirms while preserving role
    const confirm = await h.request("PUT", `/v1/operations/op_cas/participants/${lin.id}`, {
      token: TOKEN_LIN,
      body: { status: "confirmed", expected: "registered" },
    });
    expect(confirm.status).toBe(200);
    expect(confirm.json.item.status).toBe("confirmed");
    expect(confirm.json.item.role).toBe("Pilote");

    // Organizer cannot withdraw an already confirmed participant
    const badWithdraw = await h.request(
      "DELETE",
      `/v1/operations/op_cas/participants/${lin.id}?expected=confirmed`,
      { token: TOKEN_ADA }
    );
    expect(badWithdraw.status).toBe(403);

    // Stale CAS returns 409 with current state
    const stale = await h.request("PUT", `/v1/operations/op_cas/participants/${lin.id}`, {
      token: TOKEN_LIN,
      body: { status: "bench", expected: "registered" },
    });
    expect(stale.status).toBe(409);
    expect(stale.json.conflict).toBe(true);
    expect(stale.json.item.status).toBe("confirmed");

    // Organizer CAN withdraw Sol's pending invitation
    const withdraw = await h.request(
      "DELETE",
      `/v1/operations/op_cas/participants/${sol.id}?expected=registered`,
      { token: TOKEN_ADA }
    );
    expect(withdraw.status).toBe(200);
    expect(withdraw.json.item).toBeNull();
  });

  it("discussion enforces authorship, organizer moderation, revisions, pagination, and cascades on delete", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);

    await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_chat",
        invitees: [],
        data: { title: "Briefing", location: "Orison", description: "", start_time: "2026-12-22T20:00:00Z" },
      },
    });
    await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_other",
        invitees: [],
        data: { title: "Autre", location: "Orison", description: "", start_time: "2026-12-23T20:00:00Z" },
      },
    });

    const msgId = "msg_00000000-0000-4000-8000-000000000001";
    const sent = await h.request("POST", "/v1/operations/op_chat/messages", {
      token: TOKEN_LIN,
      body: { id: msgId, text: "Présent en Carrack" },
    });
    expect(sent.status).toBe(201);
    expect(sent.json.count).toBe(1);
    expect(sent.json.messages[0].revision).toBe(1);

    // Retry same send is idempotent
    const resent = await h.request("POST", "/v1/operations/op_chat/messages", {
      token: TOKEN_LIN,
      body: { id: msgId, text: "Présent en Carrack" },
    });
    expect(resent.status).toBe(200);
    expect(resent.json.count).toBe(1);

    // Ada cannot edit Lin's message
    expect(
      (
        await h.request("PATCH", `/v1/operations/op_chat/messages/${msgId}`, {
          token: TOKEN_ADA,
          body: { text: "Modifié", revision: 1 },
        })
      ).status
    ).toBe(403);

    // Lin edits
    const edited = await h.request("PATCH", `/v1/operations/op_chat/messages/${msgId}`, {
      token: TOKEN_LIN,
      body: { text: "Présent en Polaris", revision: 1 },
    });
    expect(edited.status).toBe(200);
    expect(edited.json.messages[0].revision).toBe(2);

    // Stale edit conflicts
    const staleEdit = await h.request("PATCH", `/v1/operations/op_chat/messages/${msgId}`, {
      token: TOKEN_LIN,
      body: { text: "Obsolète", revision: 1 },
    });
    expect(staleEdit.status).toBe(409);
    expect(staleEdit.json.error.code).toBe("message_conflict");

    // Counts are isolated per operation
    const counts = await h.request("GET", "/v1/operations/message-counts?ids=op_chat,op_other,op_missing", {
      token: TOKEN_ADA,
    });
    expect(counts.json).toEqual({ op_chat: 1, op_other: 0 });

    // Organizer Ada can moderate (delete) Lin's message
    const moderated = await h.request(
      "DELETE",
      `/v1/operations/op_chat/messages/${msgId}?revision=2`,
      { token: TOKEN_ADA }
    );
    expect(moderated.status).toBe(200);
    expect(moderated.json.count).toBe(0);

    // Pagination > 50 messages stays chronological
    for (let i = 1; i <= 55; i++) {
      const id = `msg_00000000-0000-4000-8000-${String(i + 10).padStart(12, "0")}`;
      await h.request("POST", "/v1/operations/op_chat/messages", {
        token: TOKEN_ADA,
        body: { id, text: `Message ${i}` },
      });
    }
    const page1 = await h.request("GET", "/v1/operations/op_chat/messages", { token: TOKEN_ADA });
    expect(page1.json.count).toBe(55);
    expect(page1.json.older).toBe(true);
    expect(page1.json.messages).toHaveLength(50);
    expect(page1.json.messages[0].text).toBe("Message 6");
    expect(page1.json.messages[49].text).toBe("Message 55");

    const pageOlder = await h.request(
      "GET",
      `/v1/operations/op_chat/messages?from=${page1.json.messages[0].id}&older=true`,
      { token: TOKEN_ADA }
    );
    expect(pageOlder.json.older).toBe(false);
    expect(pageOlder.json.messages).toHaveLength(55);
    expect(pageOlder.json.messages[0].text).toBe("Message 1");

    // Deleting operation cascades messages
    expect((await h.request("DELETE", "/v1/operations/op_chat", { token: TOKEN_ADA })).status).toBe(
      204
    );
    expect(
      (await h.request("GET", "/v1/operations/op_chat/messages", { token: TOKEN_ADA })).status
    ).toBe(404);
  });
});
