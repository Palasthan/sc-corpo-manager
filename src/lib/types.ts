export type MemberStatus = 'active' | 'away' | 'inactive';

export interface Member {
  id: string;
  handle: string;
  display_name: string;
  rank: string;
  status: MemberStatus;
  joined_at: string;
  notes: string;
  created_at: string;
}

export type ShipStatus = 'flyable' | 'ingame' | 'lent' | 'reclaim';

export interface Ship {
  id: string;
  owner_id: string;
  name: string;
  model: string;
  manufacturer: string;
  location: string;
  status: ShipStatus;
  /** true si acheté en pledge */
  pledge?: boolean;
  created_at: string;
  owner?: Pick<Member, 'id' | 'handle' | 'display_name'>;
}

export type OperationStatus = 'planned' | 'ongoing' | 'done' | 'cancelled';

export interface Operation {
  id: string;
  title: string;
  description: string;
  start_time: string;
  location: string;
  status: OperationStatus;
  created_by: string | null;
  created_at: string;
}

type ParticipantStatus = 'registered' | 'confirmed' | 'bench';

export interface OperationParticipant {
  operation_id: string;
  member_id: string;
  role: string;
  status: ParticipantStatus;
  member?: Pick<Member, 'id' | 'handle' | 'display_name' | 'rank'>;
}

export interface OperationWithParticipants extends Operation {
  participants: OperationParticipant[];
}

export interface Expense {
  id: string;
  label: string;
  amount: number;
  /** 'depense' : payer_id a payé, partagé entre participant_ids. 'gain' : payer_id a reçu, crédité aux participant_ids */
  type?: 'depense' | 'gain';
  payer_id: string;
  participant_ids: string[];
  created_at: string;
}

export type SalvageStatus = 'En cours' | 'Prêt pour vente' | 'Clôturé';
export type CMType = 'Construction Rubble' | 'Construction Pieces' | 'Construction Salvage';

export interface SalvageSession {
  id: string;
  date: string; // ISO
  crew: string[]; // handles
  rmc_scu: number;
  cm_scu: number;
  cm_type: CMType;
  price_rmc: number; // aUEC / SCU
  price_cm: number; // aUEC / SCU raffiné
  costs: number; // aUEC
  status: SalvageStatus;
  refinery_location: string;
  seller: string;
  created_at: string;
}

export interface StockLot {
  id: string;
  owner: string; // handle
  owner_id?: string;
  commodity_uuid: string;
  name: string;
  location: string;
  quality: number | null;
  scu: number;
  deposited_at: string; // ISO
  note: string;
  created_at: string;
}

export interface RefineryJob {
  id: string;
  ore_uuid: string;
  ore_name: string;
  refined_name: string;
  scu: number;
  deposited_at: string; // ISO
  min_per_scu: number; // durée estimée de raffinage par SCU
  yield_pct: number; // rendement % (0-100)
  location: string;
  status: 'running' | 'done';
  owner?: string; // handle de celui qui a déposé
  created_at: string;
}
