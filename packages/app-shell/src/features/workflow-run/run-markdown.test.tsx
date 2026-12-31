import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { RunMarkdown } from "./run-markdown";

describe("RunMarkdown", () => {
  it("renders headings, lists, code and quotes as structure", () => {
    render(
      <RunMarkdown
        text={
          "# 标题\n\n- 列表项\n\n`inline`\n\n```sh\ngo test ./...\n```\n\n> 引用"
        }
      />,
    );
    expect(screen.getByRole("heading", { name: "标题" })).toBeInTheDocument();
    expect(screen.getByRole("listitem")).toHaveTextContent("列表项");
    expect(screen.getByText("inline")).toBeInTheDocument();
    expect(screen.getByText("go test ./...")).toBeInTheDocument();
    expect(screen.getByText("引用")).toBeInTheDocument();
  });

  it("keeps links inert so run content can never navigate the shell", () => {
    const { container } = render(
      <RunMarkdown
        text={"见 [文档](https://example.com) 与 <b>原始标签</b>"}
      />,
    );
    expect(container.querySelector("a")).toBeNull();
    expect(screen.getByText("文档")).toBeInTheDocument();
    // Raw HTML stays text: the renderer never enables rehype-raw.
    expect(container.querySelector("b")).toBeNull();
    expect(screen.getByText(/原始标签/)).toBeInTheDocument();
  });

  it("keeps the start number of an ordered list that resumes after a code block", () => {
    render(
      <RunMarkdown
        text={"```sh\ngo test ./...\n```\n\n3. 第三步\n4. 第四步"}
      />,
    );
    expect(screen.getByRole("list")).toHaveAttribute("start", "3");
  });

  it("keeps the column alignment a table header requests", () => {
    render(
      <RunMarkdown text={"| 步骤 | 数量 |\n| --- | ---: |\n| 构建 | 12 |"} />,
    );
    expect(screen.getByRole("columnheader", { name: "数量" })).toHaveStyle({
      textAlign: "right",
    });
    expect(screen.getByRole("cell", { name: "12" })).toHaveStyle({
      textAlign: "right",
    });
  });

  it("renders GitHub tables as a table", () => {
    render(
      <RunMarkdown text={"| 步骤 | 状态 |\n| --- | --- |\n| 构建 | 通过 |"} />,
    );
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(
      screen.getByRole("columnheader", { name: "步骤" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("cell", { name: "通过" })).toBeInTheDocument();
  });
});
