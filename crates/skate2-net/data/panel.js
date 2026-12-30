"use strict";
// The panel's pages come whole from the server and work without this, but for the live chat.
const $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];

// The server writes the times in the zone this cookie names, in minutes ahead of UTC.
const zone = String(-new Date().getTimezoneOffset());
if (document.body.dataset.zone !== zone) {
  document.cookie = `skate2_zone=${zone}; Path=/moderationpanel; Max-Age=31536000; SameSite=Lax`;
  if (document.cookie.split("; ").includes(`skate2_zone=${zone}`)) location.reload();
}

// Who is ticked, by the buttons that act on them.
function ticked() {
  const who = $(".act.ticked .who");
  if (!who) return;
  const boxes = $$(".tick input:checked"), names = [...new Set(boxes.map(box => box.dataset.name))], bans = $(".tick input[name=ban]:checked");
  const count = bans ? boxes.length : names.length, more = names.length > 6 ? ` and ${names.length - 6} more` : "";
  $("b", who).textContent = `${count} ${bans ? "ban" : "player"}${count === 1 ? "" : "s"}:`;
  $("span", who).textContent = names.slice(0, 6).join(", ") + more;
}
addEventListener("pageshow", ticked);

document.addEventListener("change", event => {
  const el = event.target, form = el.form;
  if (el.matches(".tick input")) { ticked(); if (stuck) down(); }
  else if (form?.matches(".filters")) {
    // Another day has other sessions.
    if (el.name === "day" && form.elements.session) form.elements.session.value = "";
    form.requestSubmit();
  }
});
document.addEventListener("click", event => {
  const act = event.target.closest("[data-do]")?.dataset.do;
  if (act === "untick") $$(".tick input:checked").forEach(box => box.checked = false);
  if (act === "close") event.target.closest(".act").remove();
  if (act === "newest") down();
});
document.addEventListener("keydown", event => {
  if (event.key === "/" && !event.target.matches("input,select")) { event.preventDefault(); $("[role=search] input").focus(); }
});
// A column says its number in its panel's heading: under a mouse, or a finger.
for (const kind of ["mouseover", "click"]) document.addEventListener(kind, event => {
  const column = event.target.closest?.("[data-tell]");
  if (column) $(".end", column.closest(".box")).textContent = column.dataset.tell;
});

// The chat stays at its newest line until it is scrolled up; a live one asks for new lines.
const lines = $(".lines"), newest = $(".newest");
let stuck = !!lines, missed = 0, next = lines?.dataset.next, asking = false;
function down() { lines.scrollTop = lines.scrollHeight; }
function tell(text) { newest.hidden = !text; $("button", newest).textContent = text; }
if (lines) {
  down();
  lines.addEventListener("scroll", () => {
    stuck = lines.scrollHeight - lines.scrollTop - lines.clientHeight < 40;
    if (stuck) { missed = 0; tell(""); }
  });
}
if (next) setInterval(async () => {
  if (document.hidden || asking) return;
  asking = true;
  try {
    const answer = await fetch(lines.dataset.new + next);
    if (answer.status === 503) throw new Error();
    // Signed out, or the first line: the page itself shows it.
    if (!answer.headers.get("content-type").startsWith("text/plain")) return location.reload();
    const text = await answer.text(), end = text.indexOf("\n"), rows = text.slice(end + 1);
    next = text.slice(0, end);
    if (rows) {
      if (!$("tbody", lines)) return location.reload();
      $("tbody", lines).insertAdjacentHTML("beforeend", rows);
      missed += rows.split("<tr>").length - 1;
    }
    if (stuck) { missed = 0; down(); }
    tell(missed ? `${missed} new line${missed === 1 ? "" : "s"}, go to the newest` : "");
  } catch { tell("The server does not answer: trying again"); }
  finally { asking = false; }
}, 3000);
