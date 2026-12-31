import { Component, memo } from "react";
import type { Components } from "react-markdown";
import { MarkdownDocument } from "../chat/markdown-message";
import { markdownMetadata } from "./workspace-file-viewer-utils";

// Workspace documents must not navigate the webview or fetch external images.
const fileMarkdownComponents: Components = {
  a: ({ children }) => <span className="underline">{children}</span>,
  img: ({ alt }) => <span>{alt}</span>,
};

// File filtering and tree navigation must not reparse an unchanged document.
const MarkdownBody = memo(function MarkdownBody({
  content,
}: {
  content: string;
}) {
  const metadata = markdownMetadata(content);
  return (
    <div className="p-4">
      {metadata && (
        <pre
          className="mb-3 overflow-x-auto rounded bg-muted p-3 text-xs"
          data-selectable
        >
          {metadata}
        </pre>
      )}
      <MarkdownDocument
        content={content.slice(metadata.length)}
        components={fileMarkdownComponents}
      />
    </div>
  );
});

/** Keep parser and descendant errors local. The parent owns the source viewer,
 * jump targets and mode button, so it must switch them together on failure. */
export class FileMarkdownPreview extends Component<
  { content: string; onFailure: () => void },
  { failed: boolean }
> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch() {
    this.props.onFailure();
  }

  render() {
    return this.state.failed ? null : (
      <MarkdownBody content={this.props.content} />
    );
  }
}
