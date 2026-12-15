import "vue-router";

declare module "vue-router" {
  interface RouteMeta {
    pane?: "list" | "detail";
    tab?: string;
    depth?: number;
    overlay?: boolean;
  }
}
