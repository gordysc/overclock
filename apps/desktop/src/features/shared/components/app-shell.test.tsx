import { render, screen } from "@testing-library/react";
import { expect, test } from "vite-plus/test";

import { AppShell } from "./app-shell";

test("names the application and says what is missing", () => {
  render(<AppShell />);

  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Overclock");
  expect(screen.getByText("Target discovery is not available yet.")).toBeDefined();
});
