import { describe, expect, it } from "vitest";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

describe("Corporation roles & moderation", () => {
  it("defaults members to 'member', prevents self-promotion, and lets server admin assign roles", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);

    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    expect(ada.role).toBe("member");

    // Self-promotion attempt via PATCH /v1/members/me is ignored
    const patched = await h.request("PATCH", "/v1/members/me", {
      token: TOKEN_ADA,
      body: { display_name: "Ada", role: "admin" },
    });
    expect(patched.status).toBe(200);
    expect(patched.json.role).toBe("member");

    // Server admin promotes Ada to admin
    const promoted = await h.request("PATCH", "/v1/admin/members/Ada/role", {
      token: ADMIN_KEY,
      body: { role: "admin" },
    });
    expect(promoted.status).toBe(200);
    expect(promoted.json.role).toBe("admin");

    // Updating own profile preserves the admin role
    const afterProfileEdit = await h.request("PATCH", "/v1/members/me", {
      token: TOKEN_ADA,
      body: { status: "away" },
    });
    expect(afterProfileEdit.status).toBe(200);
    expect(afterProfileEdit.json.role).toBe("admin");
    expect(afterProfileEdit.json.status).toBe("away");
  });

  it("lets admins grant/revoke moderator role and blocks non-admins or admin demotion", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    // Make Ada an admin
    await h.request("PATCH", "/v1/admin/members/Ada/role", {
      token: ADMIN_KEY,
      body: { role: "admin" },
    });

    // Regular member cannot grant roles
    expect(
      (
        await h.request("PATCH", `/v1/members/${sol.id}/role`, {
          token: TOKEN_LIN,
          body: { role: "moderator" },
        })
      ).status
    ).toBe(403);

    // Admin grants moderator to Lin
    const grant = await h.request("PATCH", `/v1/members/${lin.id}/role`, {
      token: TOKEN_ADA,
      body: { role: "moderator" },
    });
    expect(grant.status).toBe(200);
    expect(grant.json.role).toBe("moderator");

    // Moderator still cannot manage roles
    expect(
      (
        await h.request("PATCH", `/v1/members/${sol.id}/role`, {
          token: TOKEN_LIN,
          body: { role: "moderator" },
        })
      ).status
    ).toBe(403);

    // Admin cannot promote someone to admin or demote an admin via member endpoint
    expect(
      (
        await h.request("PATCH", `/v1/members/${sol.id}/role`, {
          token: TOKEN_ADA,
          body: { role: "admin" },
        })
      ).status
    ).toBe(403);
    expect(
      (
        await h.request("PATCH", `/v1/members/${ada.id}/role`, {
          token: TOKEN_ADA,
          body: { role: "member" },
        })
      ).status
    ).toBe(403);

    // Admin revokes moderator from Lin
    const revoke = await h.request("PATCH", `/v1/members/${lin.id}/role`, {
      token: TOKEN_ADA,
      body: { role: "member" },
    });
    expect(revoke.status).toBe(200);
    expect(revoke.json.role).toBe("member");

    const members = (await h.request("GET", "/v1/members", { token: TOKEN_ADA })).json;
    expect(members.find((m: any) => m.id === ada.id).role).toBe("admin");
    expect(members.find((m: any) => m.id === lin.id).role).toBe("member");
  });

  it("allows moderators and admins to send customized real-time notifications and rejects regular members", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    // Regular member is rejected
    expect(
      (
        await h.request("POST", "/v1/moderation/notify", {
          token: TOKEN_LIN,
          body: { title: "Interdit" },
        })
      ).status
    ).toBe(403);

    // Promote Lin to moderator
    await h.request("PATCH", "/v1/admin/members/Lin/role", {
      token: ADMIN_KEY,
      body: { role: "moderator" },
    });

    const sent = await h.request("POST", "/v1/moderation/notify", {
      token: TOKEN_LIN,
      body: {
        title: "Départ flotte Pyro",
        body: "Rendez-vous hangar 4 dans 10 minutes !",
        color: "#ffb020",
        icon: "megaphone",
        sound: "05-pulsar",
        member_ids: [sol.id],
      },
    });
    expect(sent.status).toBe(200);
    expect(sent.json.ok).toBe(true);
    expect(h.notifications).toHaveLength(1);
    expect(h.notifications[0].targets).toEqual([sol.id]);
    expect(h.notifications[0].event.category).toBe("announcement");
    expect(h.notifications[0].event.badge).toBe("Annonce · Lin");
    expect(h.notifications[0].event.title).toBe("Départ flotte Pyro");
    expect(h.notifications[0].event.color).toBe("#ffb020");
    expect(h.notifications[0].event.icon).toBe("megaphone");
    expect(h.notifications[0].event.sound_name).toBe("05-pulsar");

    // Invalid icon name rejected with 422
    expect(
      (
        await h.request("POST", "/v1/moderation/notify", {
          token: TOKEN_LIN,
          body: { title: "Bad", icon: "../etc/passwd" },
        })
      ).status
    ).toBe(422);
  });
});
