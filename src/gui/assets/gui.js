// Minimal web GUI shell; the full single-page app is added in a later task.
(async function () {
  try {
    const response = await fetch("/api/auth/session", { credentials: "same-origin" });
    if (!response.ok) {
      return;
    }
  } catch (_error) {
    // The login UI is added with the full single-page app.
  }
})();
