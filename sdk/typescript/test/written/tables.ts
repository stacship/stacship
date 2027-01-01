// Written by `stacship sdk`. Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.
/* eslint-disable */

/** What a `json` or `jsonb` column can hold. */
export type Json = string | number | boolean | null | Json[] | { [key: string]: Json | undefined };

/** The project's tables and views. */
export type Tables = {
  "Order Items": {
    Row: {
      /**
       * `bigint`
       * JavaScript rounds numbers above 9007199254740991.
       */
      "menu-id": number;
      menu_id: number;
      class: string | null;
      hashCode: number | null;
      row: string | null;
      json: Json | null;
      "2nd name": string | null;
      "it's $5\\": string | null;
      "日本": string | null;
    };
    Insert: {
      "menu-id": number;
      menu_id: number;
      class?: string | null;
      hashCode?: number | null;
      row?: string | null;
      json?: Json | null;
      "2nd name"?: string | null;
      "it's $5\\"?: string | null;
      "日本"?: string | null;
    };
    Update: {
      "menu-id"?: number;
      menu_id?: number;
      class?: string | null;
      hashCode?: number | null;
      row?: string | null;
      json?: Json | null;
      "2nd name"?: string | null;
      "it's $5\\"?: string | null;
      "日本"?: string | null;
    };
  };
  data: {
    Row: {
      id: number;
    };
    Insert: {
      id: number;
    };
    Update: {
      id?: number;
    };
  };
  db: {
    Row: {
      id: number;
    };
    Insert: {
      id: number;
    };
    Update: {
      id?: number;
    };
  };
  menu_totals: {
    Row: {
      status: "open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本" | null;
      /** `numeric` */
      total: number | null;
    };
    Insert: never;
    Update: never;
  };
  /**
   * What people can order
   * Every day
   */
  menus: {
    Row: {
      /**
       * `bigint`
       * JavaScript rounds numbers above 9007199254740991.
       */
      id: number;
      title: string;
      status: "open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本";
      history: ("open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本")[] | null;
      color: "red" | null;
      /** `positive` */
      amount: number;
      /** `numeric(8,2)` */
      price: number;
      /** `numeric` */
      tax: number | null;
      /** `real` */
      rate: number | null;
      /** `double precision[]` */
      rates: number[];
      paid: boolean;
      /** `text[]` */
      tags: string[];
      /** `integer[]` */
      grid: Json | null;
      /** `place` */
      place: Json | null;
      details: Json;
      /** `json[]` */
      notes: Json[] | null;
      /**
       * `date`
       * The last day *\/ `$x`
       * } broken
       */
      due: string | null;
      /** `timestamp with time zone` */
      created_at: string;
      /** `timestamp with time zone[]` */
      item: string[];
      /** `timestamp with time zone` */
      seen_at: string | null;
    };
    Insert: {
      title: string;
      status?: "open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本";
      history?: ("open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本")[] | null;
      color?: "red" | null;
      amount: number;
      price: number;
      rate?: number | null;
      rates?: number[];
      paid?: boolean;
      tags: string[];
      grid?: Json | null;
      place?: Json | null;
      details: Json;
      notes?: Json[] | null;
      due?: string | null;
      created_at?: string;
      item?: string[];
      seen_at?: string | null;
    };
    Update: {
      title?: string;
      status?: "open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本";
      history?: ("open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本")[] | null;
      color?: "red" | null;
      amount?: number;
      price?: number;
      rate?: number | null;
      rates?: number[];
      paid?: boolean;
      tags?: string[];
      grid?: Json | null;
      place?: Json | null;
      details?: Json;
      notes?: Json[] | null;
      due?: string | null;
      created_at?: string;
      item?: string[];
      seen_at?: string | null;
    };
  };
  order_items: {
    Row: {
      /** `uuid` */
      id: string;
    };
    Insert: {
      id?: string;
    };
    Update: {
      id?: string;
    };
  };
};
