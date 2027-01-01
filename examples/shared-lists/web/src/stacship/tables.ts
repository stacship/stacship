// Written by `stacship sdk`. Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.
/* eslint-disable */

/** What a `json` or `jsonb` column can hold. */
export type Json = string | number | boolean | null | Json[] | { [key: string]: Json | undefined };

/** The project's tables and views. */
export type Tables = {
  items: {
    Row: {
      /**
       * `bigint`
       * JavaScript rounds numbers above 9007199254740991.
       */
      id: number;
      /** `uuid` */
      list_id: string;
      text: string;
      done: boolean;
      section: string | null;
      position: number;
      photo: string | null;
      /** `timestamp with time zone` */
      created_at: string;
    };
    Insert: {
      list_id: string;
      text: string;
      done?: boolean;
      section?: string | null;
      position?: number;
      photo?: string | null;
      created_at?: string;
    };
    Update: {
      list_id?: string;
      text?: string;
      done?: boolean;
      section?: string | null;
      position?: number;
      photo?: string | null;
      created_at?: string;
    };
  };
  lists: {
    Row: {
      /** `uuid` */
      id: string;
      name: string;
      /** `uuid` */
      owner: string;
      /** `timestamp with time zone` */
      created_at: string;
      /** `timestamp with time zone` */
      updated_at: string;
    };
    Insert: {
      id?: string;
      name: string;
      owner?: string;
      created_at?: string;
      updated_at?: string;
    };
    Update: {
      id?: string;
      name?: string;
      owner?: string;
      created_at?: string;
      updated_at?: string;
    };
  };
  members: {
    Row: {
      /** `uuid` */
      list_id: string;
      email: string;
    };
    Insert: {
      list_id: string;
      email: string;
    };
    Update: {
      list_id?: string;
      email?: string;
    };
  };
};
