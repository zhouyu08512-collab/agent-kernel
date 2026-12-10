import React from "react";
import { createRoot } from "react-dom/client";
import "./styles/tokens.css";
import { App } from "./App";

class StudioErrorBoundary extends React.Component<
  { children: React.ReactNode },
  { error: Error | null }
> {
  constructor(props: { children: React.ReactNode }) {
    super(props);
    this.state = { error: null };
  }

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  render() {
    if (this.state.error) {
      return (
        <div className="flex h-screen w-screen items-center justify-center bg-app p-6 text-ink">
          <div className="max-w-lg rounded-2xl border border-hairline bg-card p-6 space-y-3">
            <h1 className="text-[16px] font-semibold text-danger">
              Agent Kernel Studio Render Error
            </h1>
            <pre className="overflow-auto rounded-lg bg-inset p-3 font-mono text-[12px] text-ink-secondary">
              {this.state.error.message}
            </pre>
            <button
              type="button"
              onClick={() => window.location.reload()}
              className="cursor-pointer rounded-lg bg-accent px-3.5 py-1.5 text-[12.5px] font-medium text-white"
            >
              Reload Studio
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <React.StrictMode>
      <StudioErrorBoundary>
        <App />
      </StudioErrorBoundary>
    </React.StrictMode>,
  );
}
