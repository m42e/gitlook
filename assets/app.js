const filter = document.getElementById("filter");
if (filter) {
  const items = [...document.querySelectorAll("#repos li")];
  const apply = () => {
    const words = filter.value.toLowerCase().split(/\s+/);
    for (const li of items) {
      const name = li.querySelector("a").textContent.toLowerCase();
      li.hidden = !words.every((w) => name.includes(w));
    }
  };
  filter.addEventListener("input", apply);
  filter.addEventListener("keydown", (e) => {
    if (e.key === "Enter") items.find((li) => !li.hidden)?.querySelector("a").click();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "/" && document.activeElement !== filter) {
      e.preventDefault();
      filter.focus();
    }
  });
  apply();
}

for (const button of document.querySelectorAll("[data-copy]")) {
  button.addEventListener("click", async () => {
    await navigator.clipboard.writeText(button.dataset.copy);
    button.textContent = "Copied";
    setTimeout(() => (button.textContent = "Copy"), 1500);
  });
}

// Close the branch list when clicking somewhere else.
document.addEventListener("click", (e) => {
  for (const d of document.querySelectorAll("details.refs[open]")) {
    if (!d.contains(e.target)) d.open = false;
  }
});
